//! The console and the local CLI use separate credentials. Peer traffic uses
//! its own mutually authenticated listener and cannot call these endpoints.
use crate::{
    host::App,
    library::Library,
    local::{Controls, Principal, token},
    proxy::{self, Proxy},
    relay, worker,
};
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::write_private;
use agentdrome_transport::Request;
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Query, Request as HttpRequest, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub port: u16,
    web: String,
    cli: String,
}
impl Endpoint {
    pub fn read(home: &Path) -> Result<Self> {
        let bytes = fs::read(home.join("endpoint.json"))
            .context("service is not running; run agentdrome serve")?;
        let result: Self = serde_json::from_slice(&bytes)?;
        ensure!(
            result.port != 0
                && [&result.web, &result.cli]
                    .iter()
                    .all(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit())),
            "invalid local service marker"
        );
        Ok(result)
    }
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/#token={}", self.port, self.web)
    }
    pub async fn call(&self, req: &Request) -> Result<Value> {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(if req.method == "replace" {
                1800
            } else if req.method == "confirm" {
                345
            } else {
                115
            }))
            .build()?
            .post(format!("http://127.0.0.1:{}/internal", self.port))
            .bearer_auth(&self.cli)
            .json(req)
            .send()
            .await
            .context("could not reach the local host")?;
        let status = response.status();
        let mut v: Value = response.json().await?;
        if !status.is_success() {
            return Err(serde_json::from_value::<Fault>(v["error"].take())
                .unwrap_or_else(|_| Fault::new("request_failed", status.to_string()))
                .into());
        }
        Ok(v)
    }
}
fn reply(result: Outcome<Value>) -> Response {
    match result {
        Ok(data) => Json(data).into_response(),
        Err(err) => {
            let status = match err.code.as_str() {
                "unauthorized" => StatusCode::UNAUTHORIZED,
                "forbidden" => StatusCode::FORBIDDEN,
                "offline" | "unavailable" | "plugin_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                "not_found" => StatusCode::NOT_FOUND,
                "busy" => StatusCode::TOO_MANY_REQUESTS,
                "conflict" | "expired" | "ambiguous" => StatusCode::CONFLICT,
                "plugin_timeout" | "outcome_unknown" => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, Json(json!({"error":err}))).into_response()
        }
    }
}
#[derive(Clone)]
struct Gate {
    endpoint: Endpoint,
    controls: Arc<Controls>,
    #[cfg(target_os = "linux")]
    identity: Arc<crate::identity::Identity>,
}

fn authenticate(gate: &Gate, req: &HttpRequest) -> Option<Principal> {
    let supplied = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))?;
    let matches = |expected: &str| bool::from(expected.as_bytes().ct_eq(supplied.as_bytes()));
    if req.uri().path() == "/internal" {
        return (matches(&gate.endpoint.cli) && !req.headers().contains_key(header::ORIGIN))
            .then_some(Principal::Cli);
    }
    if matches(&gate.endpoint.web) {
        return Some(Principal::Temporary);
    }
    #[cfg(target_os = "linux")]
    if supplied.starts_with("admin.") {
        return gate
            .identity
            .authenticate(req.method(), req.headers())
            .map(Principal::Admin);
    }
    let cookies = req.headers().get(header::COOKIE)?.to_str().ok()?;
    gate.controls.authenticate(supplied, cookies)
}

async fn authorized(State(gate): State<Gate>, mut req: HttpRequest, next: Next) -> Response {
    let Some(principal) = authenticate(&gate, &req) else {
        return reply(Err(Fault::new(
            "unauthorized",
            "Sign in to the local console",
        )));
    };
    #[cfg(target_os = "linux")]
    if crate::supervisor::maintenance() && !matches!(principal, Principal::Admin(_)) {
        return reply(Err(Fault::new(
            "forbidden",
            "Maintenance requires an administrator",
        )));
    }
    #[cfg(target_os = "linux")]
    if let Principal::Admin(admin) = &principal
        && let Err(error) = gate.identity.check(admin, false)
    {
        return reply(Err(error));
    }
    req.extensions_mut().insert(principal);
    req.extensions_mut().insert(gate.controls);
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// The WebAuthn ceremony precedes login. The identity service verifies the
/// configured origin and binds every sensitive step to its own session.
#[cfg(target_os = "linux")]
async fn identity(
    State(app): State<Arc<App>>,
    Extension(service): Extension<Arc<crate::identity::Identity>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut response = match service.handle(app.core.store(), &headers, body) {
        Ok(result) => {
            let mut response = Json(result.body).into_response();
            if let Some(cookie) = result.cookie {
                let Ok(cookie) = HeaderValue::from_str(&cookie) else {
                    return reply(Err(Fault::new("outcome_unknown", "Sign in again")));
                };
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            response
        }
        Err(error) => reply(Err(error)),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
#[derive(Deserialize)]
struct Target {
    #[serde(default)]
    node: String,
}
async fn snapshot(State(app): State<Arc<App>>, Query(q): Query<Target>) -> Response {
    reply(
        app.dispatch(Request::new("snapshot", json!({"node":q.node})), false)
            .await,
    )
}
async fn doctor(State(app): State<Arc<App>>, Query(q): Query<Target>) -> Response {
    if !q.node.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    reply(app.dispatch(Request::new("doctor", json!({})), false).await)
}
async fn fleet(State(app): State<Arc<App>>, Query(q): Query<Target>) -> Response {
    if !q.node.is_empty() {
        return reply(Err(crate::host::invalid()));
    }
    reply(app.dispatch(Request::new("fleet", json!({})), false).await)
}
async fn audit(State(app): State<Arc<App>>, Query(q): Query<Target>) -> Response {
    reply(
        app.dispatch(Request::new("audit", json!({"node":q.node})), false)
            .await,
    )
}
async fn invoke(State(app): State<Arc<App>>, Json(body): Json<Value>) -> Response {
    reply(app.dispatch(Request::new("invoke", body), false).await)
}
async fn confirm(State(app): State<Arc<App>>, Json(body): Json<Value>) -> Response {
    reply(app.dispatch(Request::new("confirm", body), false).await)
}
async fn local(
    State(app): State<Arc<App>>,
    Extension(principal): Extension<Principal>,
    Extension(controls): Extension<Arc<Controls>>,
    Json(body): Json<Value>,
) -> Response {
    match controls.web(app.core.store(), principal, body) {
        Err(error) => reply(Err(error)),
        Ok(result) => {
            let mut response = Json(result.body).into_response();
            if let Some(cookie) = result.cookie {
                let Ok(header) = HeaderValue::from_str(&cookie) else {
                    return reply(Err(Fault::new(
                        "outcome_unknown",
                        "Check remembered devices",
                    )));
                };
                response.headers_mut().insert(header::SET_COOKIE, header);
            }
            response
        }
    }
}
async fn cli(
    State(app): State<Arc<App>>,
    Extension(proxy): Extension<Arc<Proxy>>,
    Extension(controls): Extension<Arc<Controls>>,
    Extension(library): Extension<Arc<Library>>,
    Json(req): Json<Request>,
) -> Response {
    if req.method == "reader" {
        return reply(library.manage(&app.core, req.params).await);
    }
    if req.method == "proxy.lease" {
        return reply(proxy.lease(&app, req.params).await);
    }
    if req.method == "local" {
        return reply(controls.cli(app.core.store(), req.params));
    }
    reply(app.dispatch(req, true).await)
}

#[cfg(target_os = "linux")]
async fn management(
    State(app): State<Arc<App>>,
    Extension(principal): Extension<Principal>,
    Json(body): Json<Value>,
) -> Response {
    let Principal::Admin(admin) = principal else {
        return reply(Err(Fault::new("forbidden", "Sign in as administrator")));
    };
    reply(crate::management::web(&app, admin, body).await)
}

async fn library(
    State(app): State<Arc<App>>,
    Extension(principal): Extension<Principal>,
    Extension(library): Extension<Arc<Library>>,
    Json(body): Json<Value>,
) -> Response {
    reply(library.web(&app.core, principal, body).await)
}

struct Serving(PathBuf);
impl Drop for Serving {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn default_web(executable: &Path) -> PathBuf {
    let beside = executable.with_file_name("web");
    if beside.is_dir() {
        return beside;
    }
    // Convenience for a local Cargo checkout. A copied release must never
    // look up its UI using an absolute path from the builder's environment.
    if let Some(target) = executable.ancestors().nth(2)
        && target.ends_with("target")
        && let Some(root) = target.parent()
        && root.join("apps/agentdrome/Cargo.toml").is_file()
    {
        return root.join("apps/web/dist");
    }
    #[cfg(debug_assertions)]
    return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../web/dist");
    #[cfg(not(debug_assertions))]
    beside
}

pub async fn serve(
    app: Arc<App>,
    port: u16,
    peers: Option<SocketAddr>,
    web: Option<PathBuf>,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    if !crate::supervisor::updates::admit(&app).await? {
        return Ok(());
    }
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = tcp.local_addr()?.port();
    let endpoint = Endpoint {
        port,
        cli: token(),
        web: token(),
    };
    let (controls, schedule) = Controls::open(app.core.store())?;
    let proxy_service = Arc::new(Proxy::new(port));
    #[cfg(target_os = "linux")]
    let identity_service = Arc::new(crate::identity::Identity::open(app.core.store(), port)?);
    #[cfg(target_os = "linux")]
    app.management.attach(
        &app,
        controls.clone(),
        identity_service.clone(),
        proxy_service.clone(),
    )?;
    let gate = Gate {
        endpoint: endpoint.clone(),
        controls,
        #[cfg(target_os = "linux")]
        identity: identity_service.clone(),
    };
    // The local listener is bound. Set the mode before any peer can read
    // its first snapshot; a short-lived CLI host never enters this path.
    #[cfg(target_os = "linux")]
    let maintenance = crate::supervisor::maintenance();
    #[cfg(not(target_os = "linux"))]
    let maintenance = false;
    if !maintenance {
        app.mark_serving();
    }
    #[cfg(target_os = "linux")]
    let peer_addr = if maintenance {
        app.network.start(peers, app.clone()).await?
    } else {
        let address = app
            .network
            .start_with_enrollment(peers, app.clone(), app.clone())
            .await?;
        app.management.listening(address)?;
        address
    };
    #[cfg(not(target_os = "linux"))]
    let peer_addr = app.network.start(peers, app.clone()).await?;
    let api = Router::new().route("/api/v1/snapshot", get(snapshot));
    let api = if maintenance {
        api
    } else {
        api.route("/api/v1/fleet", get(fleet))
            .route("/api/v1/plugins/doctor", get(doctor))
            .route("/api/v1/audit", get(audit))
            .route("/api/v1/invoke", post(invoke))
            .route("/api/v1/confirm", post(confirm))
            .route("/api/v1/local", post(local))
            .route("/api/v1/library", post(library))
            .route("/internal", post(cli))
    };
    #[cfg(target_os = "linux")]
    let api = api.route("/api/v1/management", post(management));
    let api = api.route_layer(middleware::from_fn_with_state(gate, authorized));
    #[cfg(target_os = "linux")]
    let api = api
        .route(
            "/api/v1/identity",
            post(identity).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .layer(Extension(identity_service));
    let api = if maintenance {
        api
    } else {
        api.route(
            "/gateway/:id/*path",
            get(relay::forward).post(relay::forward),
        )
        .route(
            "/proxy/:app/*path",
            get(proxy::forward).post(proxy::forward),
        )
        .layer(Extension(proxy_service))
        .layer(Extension(Arc::new(Library::default())))
    };
    let mut router = api
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state(app.clone());
    let web = match web {
        Some(path) => path,
        None => default_web(&std::env::current_exe()?),
    };
    if web.is_dir() {
        let root = web.canonicalize()?;
        ensure!(
            !app.core.store().home().starts_with(&root),
            "The Web build must not expose the private home"
        );
        ensure!(
            web.join("index.html").is_file(),
            "web directory is missing index.html"
        );
        router = router.fallback_service(ServeDir::new(web));
    } else {
        eprintln!("No UI build found. Run npm run build in apps/web or pass --web-dir.");
    }
    let path = app.core.store().home().join("endpoint.json");
    write_private(&path, &serde_json::to_vec(&endpoint)?)?;
    let _guard = Serving(path);
    #[cfg(target_os = "linux")]
    let scripts = (!maintenance).then(|| app.core.start_script_services());
    if !maintenance {
        worker::start(app, port, schedule);
    }
    #[cfg(target_os = "linux")]
    crate::supervisor::ready(port, peer_addr).await?;
    eprintln!(
        "Agentdrome listening on http://127.0.0.1:{port} (use 'agentdrome ui' for the private link)"
    );
    if let Some(addr) = peer_addr {
        eprintln!("Agentdrome peer listener wss://{addr}")
    }
    let result = axum::serve(tcp, router)
        .with_graceful_shutdown(shutdown())
        .await;
    #[cfg(target_os = "linux")]
    if let Some(scripts) = scripts {
        scripts.shutdown().await?;
    }
    result?;
    Ok(())
}
async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
