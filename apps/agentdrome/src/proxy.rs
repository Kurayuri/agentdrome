//! Local-only credentials are leases on an approved routing generation.
//! They are never accepted on the console, the peer link or the hub relay.
mod budget;
mod dispatch;
use crate::{
    host::{App, invalid},
    native, relay,
};
use agentdrome_contracts::{Fault, Invoke, Outcome};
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
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(8 * 60 * 60);
const MAX_SESSIONS: usize = 64;

#[derive(Clone)]
struct Scope {
    generation: String,
    session_hash: String,
    caller: Option<budget::Caller>,
}

struct Lease {
    app: String,
    identifier: String,
    scope: Scope,
    protocol: String,
    started: Instant,
}

pub struct Proxy {
    boot: Uuid,
    port: u16,
    leases: Mutex<Vec<Lease>>,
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

async fn route(host: &App, app: &str, generation: Option<&str>) -> Outcome<Value> {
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
    Ok(result)
}

impl Proxy {
    pub fn new(port: u16) -> Self {
        Self {
            boot: Uuid::new_v4(),
            port,
            leases: Mutex::default(),
        }
    }

    /// Only /internal with the CLI principal reaches this method. Never put
    /// grants in CLI arguments, URL query parameters or serialized previews.
    pub async fn lease(&self, host: &App, params: Value) -> Outcome<Value> {
        let Launch {
            app,
            native,
            caller,
        } = serde_json::from_value(params).map_err(|_| invalid())?;
        if !application(&app) {
            return Err(invalid());
        }
        let route = route(host, &app, None).await?;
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
            Some(name) => Some(budget::Caller::issue(host, &app, name, &route).await?),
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
                && (session.app != app || session.scope.generation == generation)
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
            scope: Scope {
                generation: generation.into(),
                // Independent of the local bearer, stable only for this lease.
                session_hash: format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes())),
                caller,
            },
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
                return Some(session.scope.clone());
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
    let Ok(current) = route(&host, &app, Some(&scope.generation)).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let request = dispatch::Request {
        app,
        scope,
        primary: current,
        boot: proxy.boot,
        input: json!({"path":path,"method":method.as_str(),"sse":uri.query()==Some("alt=sse"),
                      "body":STANDARD.encode(body)}),
    };
    let (tx, rx) = mpsc::channel::<Value>(8);
    tokio::spawn(request.serve(host, tx));
    relay::respond(rx).await
}
