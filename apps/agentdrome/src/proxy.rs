//! Local-only credentials are leases on an approved routing generation.
//! They are never accepted on the console, the peer link or the hub relay.
mod budget;
mod dispatch;
use crate::{
    host::{App, invalid},
    native, relay,
};
use agentdrome_contracts::{Fault, Invoke, Outcome};
use agentdrome_core::PluginSource;
use axum::{
    Extension,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(8 * 60 * 60);
const MAX_SESSIONS: usize = 64;

type Permission = dyn Fn() -> bool + Send + Sync;

#[derive(Clone)]
struct Scope {
    generation: String,
    session_hash: String,
    caller: Option<budget::Caller>,
    // Only the registered lease owns the strong reference. A request that
    // was waiting for a budget or policy cannot outlive its authorization.
    approval: Option<(u64, Weak<Permission>)>,
}

impl Scope {
    async fn authorized(&self, host: &App) -> bool {
        let Some((generation, permit)) = &self.approval else {
            return true;
        };
        host.core.generation().await == *generation && permit.upgrade().is_some_and(|check| check())
    }
}

struct Lease {
    app: String,
    identifier: String,
    generation: String,
    session_hash: String,
    caller: Option<budget::Caller>,
    approval: Option<(u64, Arc<Permission>)>,
    protocol: String,
    started: Instant,
}

impl Lease {
    fn scope(&self) -> Scope {
        Scope {
            generation: self.generation.clone(),
            session_hash: self.session_hash.clone(),
            caller: self.caller.clone(),
            approval: self
                .approval
                .as_ref()
                .map(|(revision, check)| (*revision, Arc::downgrade(check))),
        }
    }
}

pub struct Proxy {
    boot: Uuid,
    port: u16,
    leases: Mutex<Vec<Lease>>,
}

/// Non-serializable, held by one supervised child. It cannot revoke a lease
/// of a different process, including one using the same routing generation.
#[cfg(target_os = "linux")]
pub(crate) struct ManagedLease {
    proxy: Arc<Proxy>,
    key: zeroize::Zeroizing<String>,
    permission: Weak<Permission>,
}

#[cfg(target_os = "linux")]
impl ManagedLease {
    pub(crate) fn active(&self) -> bool {
        self.permission.upgrade().is_some_and(|check| check())
            && self.proxy.leases.lock().is_ok_and(|leases| {
                leases.iter().any(|entry| {
                    entry.identifier == self.key.as_str() && entry.started.elapsed() < TTL
                })
            })
    }

    pub(crate) fn url(&self) -> String {
        format!("http://127.0.0.1:{}/proxy/codex/v1", self.proxy.port)
    }

    pub(crate) fn configure(&self, command: &mut tokio::process::Command) {
        let url = self.url();
        command
            .env("AGENTDROME_PROXY_KEY", self.key.as_str())
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .args(["-c", "model_provider=\"agentdrome_proxy\""])
            .arg("-c").arg(format!(
                "model_providers.agentdrome_proxy={{name=\"Agentdrome\",wire_api=\"responses\",base_url=\"{url}\",env_key=\"AGENTDROME_PROXY_KEY\",request_max_retries=0,stream_max_retries=0}}"
            ));
    }
}

#[cfg(target_os = "linux")]
impl Drop for ManagedLease {
    fn drop(&mut self) {
        if let Ok(mut leases) = self.proxy.leases.lock() {
            leases.retain(|entry| entry.identifier != self.key.as_str());
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    app: String,
    native: bool,
    caller: Option<String>,
}

fn application(app: &str) -> bool {
    agentdrome_native_spec::lookup(app)
        .is_some_and(|spec| spec.direct.is_some() || !spec.proxy_only.is_empty())
}

/// Ephemeral selection for this lease check or request. Never serialize the
/// host's trust decision into the route, the lease or a plugin call.
#[derive(Clone)]
struct VerifiedRoute {
    data: Value,
    source: PluginSource,
}

async fn route(host: &App, app: &str, generation: Option<&str>) -> Outcome<VerifiedRoute> {
    let params = generation.map_or_else(|| json!({}), |v| json!({"generation":v}));
    let result = host
        .local_service(&Invoke::new("proxy.resolve", params).app(app))
        .await?;
    if result["app"] != app
        || !matches!(
            agentdrome_native_spec::lookup(app)
                .and_then(|spec| spec.route(result["protocol"].as_str()?)),
            Some(
                agentdrome_native_spec::Route::Direct(_) | agentdrome_native_spec::Route::ProxyOnly
            )
        )
        || !result["generation"].is_string()
        || !result["provider_id"].is_string()
        || !result["provider_revision"].is_u64()
        || !result["model"].is_string()
        || generation.is_some_and(|expected| result["generation"] != expected)
    {
        return Err(invalid());
    }
    let wire = result["protocol"].as_str().ok_or_else(invalid)?;
    let req = Invoke::new(format!("gateway.local.{wire}"), Value::Null).app(app);
    let (id, source) = host.core.verified_source(&req).await?;
    if !crate::gateway::matches_adapter(&result, &id, source) {
        return Err(Fault::new("forbidden", "代理实现或授权已改变"));
    }
    Ok(VerifiedRoute {
        data: result,
        source,
    })
}

impl Proxy {
    pub fn new(port: u16) -> Self {
        Self {
            boot: Uuid::new_v4(),
            port,
            leases: Mutex::default(),
        }
    }

    /// Cancel only Web leases for this exact authorization. CLI leases are
    /// still validated through the original proxy.resolve generation check.
    #[cfg(target_os = "linux")]
    pub(crate) fn revoke_managed(&self, generation: &str) {
        if let Ok(mut leases) = self.leases.lock() {
            leases.retain(|lease| lease.approval.is_none() || lease.generation != generation);
        }
    }

    /// Only /internal with the CLI principal reaches this method. Never put
    /// grants in CLI arguments, URL query parameters or serialized previews.
    pub async fn lease(&self, host: &App, params: Value) -> Outcome<Value> {
        let launch = serde_json::from_value(params).map_err(|_| invalid())?;
        self.issue(host, launch, None).await
    }

    /// The Web path cannot supply a binary, arguments, a URL or an upstream
    /// credential. Match the complete confirmed routing tree before issuance.
    #[cfg(target_os = "linux")]
    pub(crate) async fn managed(
        self: &Arc<Self>,
        host: &App,
        generation: u64,
        expected: &Value,
        caller: Option<String>,
        permission: Arc<Permission>,
    ) -> Outcome<ManagedLease> {
        if expected["app"] != "codex" || expected["protocol"] != "responses" || !permission() {
            return Err(Fault::new("forbidden", "Proxy launch is not approved"));
        }
        let launch = Launch {
            app: "codex".into(),
            native: false,
            caller,
        };
        let reference = Arc::downgrade(&permission);
        let approval = (expected, generation, permission);
        let mut grant = self.issue(host, launch, Some(approval)).await?;
        let Value::String(key) = grant["api_key"].take() else {
            return Err(invalid());
        };
        Ok(ManagedLease {
            proxy: self.clone(),
            key: zeroize::Zeroizing::new(key),
            permission: reference,
        })
    }

    async fn issue(
        &self,
        host: &App,
        Launch {
            app,
            native,
            caller,
        }: Launch,
        managed: Option<(&Value, u64, Arc<Permission>)>,
    ) -> Outcome<Value> {
        if !application(&app) {
            return Err(invalid());
        }
        let verified = route(host, &app, None).await?;
        let route = &verified.data;
        if managed
            .as_ref()
            .is_some_and(|(expected, _, _)| *expected != route)
        {
            return Err(Fault::new("conflict", "Approved proxy route changed"));
        }
        let generation = route["generation"].as_str().ok_or_else(invalid)?;
        let protocol = route["protocol"].as_str().ok_or_else(invalid)?;
        if native
            && !matches!(
                agentdrome_native_spec::lookup(&app).and_then(|spec| spec.route(protocol)),
                Some(agentdrome_native_spec::Route::Direct(_))
            )
        {
            return Err(Fault::new(
                "unavailable",
                "当前协议不适用于原生客户端，请用 proxy exec 启动兼容程序。",
            ));
        }
        // Validate the model before issuing a native lease. An explicit
        // external command takes no generated --model argument.
        #[cfg(target_os = "linux")]
        if native {
            agentdrome_platform::launch::validate_model(
                route["model"].as_str().ok_or_else(invalid)?,
            )
            .map_err(|_| Fault::new("invalid_model", "模型不适用于原生启动参数"))?;
        }
        let caller = match caller {
            Some(name) => Some(budget::Caller::issue(host, &app, name, &verified).await?),
            None => None,
        };
        let root = format!("http://127.0.0.1:{}/proxy/{app}", self.port);
        let base = match protocol {
            "responses" | "chat" => format!("{root}/v1"),
            _ => root,
        };
        let identifier = format!("adp-{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let grant = json!({"app":app,"protocol":protocol,"model":route["model"],"base_url":base,
            "api_key":identifier,"provider_id":route["provider_id"],"revision":route["provider_revision"]});
        let result = if native {
            native::launch_plan(&app, grant)?
        } else {
            grant
        };
        let mut leases = self.leases.lock().unwrap();
        leases.retain(|session| {
            session.started.elapsed() < TTL
                && (session.app != app || session.generation == generation)
        });
        if leases.iter().filter(|item| item.app == app).count() >= MAX_SESSIONS {
            return Err(Fault::new(
                "busy",
                "本应用代理会话数已达上限。请稍后重试，或重新确认配置使旧会话失效。",
            ));
        }
        leases.push(Lease {
            app,
            identifier,
            generation: generation.into(),
            // Independent of the local bearer, stable only for this lease.
            session_hash: format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes())),
            caller,
            approval: managed.map(|(_, revision, check)| (revision, check)),
            protocol: protocol.into(),
            started: Instant::now(),
        });
        Ok(result)
    }

    fn authenticate(&self, app: &str, headers: &HeaderMap) -> Option<Scope> {
        if headers.contains_key("origin")
            || headers.contains_key("cookie")
            || ["authorization", "x-api-key", "x-goog-api-key"]
                .iter()
                .map(|name| headers.get_all(*name).iter().count())
                .sum::<usize>()
                != 1
        {
            return None;
        }
        let leases = self.leases.lock().unwrap();
        for session in leases
            .iter()
            .filter(|s| s.app == app && s.started.elapsed() < TTL)
        {
            let key = match session.protocol.as_str() {
                "anthropic" => headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                "gemini" => headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                _ => headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer ")),
            };
            if key.is_some_and(|v| bool::from(session.identifier.as_bytes().ct_eq(v.as_bytes()))) {
                return Some(session.scope());
            }
        }
        None
    }
}

pub async fn forward(
    State(host): State<Arc<App>>,
    Extension(proxy): Extension<Arc<Proxy>>,
    Path((app, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !application(&app)
        || uri.scheme().is_some()
        || uri.authority().is_some()
        || uri.path() != format!("/proxy/{app}/{path}")
        || headers.get("host").and_then(|v| v.to_str().ok())
            != Some(&format!("127.0.0.1:{}", proxy.port))
        || !matches!(uri.query(), None | Some("alt=sse"))
        || path.len() > 512
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(scope) = proxy.authenticate(&app, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !scope.authorized(&host).await {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(current) = route(&host, &app, Some(&scope.generation)).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !scope.authorized(&host).await {
        return StatusCode::FORBIDDEN.into_response();
    }
    let request = dispatch::Request {
        app,
        scope,
        primary: current,
        boot: proxy.boot,
        input: json!({"path":path,"method":method.as_str(),"sse":uri.query()==Some("alt=sse"),
                      "body":STANDARD.encode(body)}),
    };
    let (tx, rx) = mpsc::channel::<agentdrome_transport::Delivery>(8);
    tokio::spawn(request.serve(host, tx));
    relay::respond(rx).await
}

#[cfg(all(test, target_os = "linux"))]
mod managed_tests {
    use super::*;

    fn child(proxy: &Arc<Proxy>, name: &str, generation: &str) -> ManagedLease {
        let permission: Arc<Permission> = Arc::new(|| true);
        let reference = Arc::downgrade(&permission);
        proxy.leases.lock().unwrap().push(Lease {
            app: "codex".into(),
            identifier: name.into(),
            protocol: "responses".into(),
            started: Instant::now(),
            generation: generation.into(),
            session_hash: "dummy".into(),
            caller: None,
            approval: Some((3, permission)),
        });
        ManagedLease {
            proxy: proxy.clone(),
            key: zeroize::Zeroizing::new(name.into()),
            permission: reference,
        }
    }

    #[test]
    fn each_process_drops_only_its_own_lease_and_never_passes_keys_as_argv() {
        let proxy = Arc::new(Proxy::new(1234));
        let first = child(&proxy, "fake-first", "v1");
        let other = child(&proxy, "fake-other", "v1");
        let next = child(&proxy, "fake-next", "v2");
        let mut cmd = tokio::process::Command::new("fixture");
        first.configure(&mut cmd);
        assert!(
            cmd.as_std()
                .get_args()
                .all(|s| !s.to_string_lossy().contains("fake-first"))
        );
        assert!(first.active() && other.active() && next.active());
        drop(first);
        assert_eq!(proxy.leases.lock().unwrap().len(), 2);
        assert!(other.active());
        let in_flight = proxy.leases.lock().unwrap()[0].scope();
        proxy.revoke_managed("v1");
        assert!(!other.active());
        assert!(in_flight.approval.unwrap().1.upgrade().is_none());
        assert!(next.active());
        drop(next);
        assert!(proxy.leases.lock().unwrap().is_empty());
    }
}
