//! The console and the local CLI use separate credentials. Peer traffic uses
//! its own mutually authenticated listener and cannot call these endpoints.
use crate::{host::App, relay, worker};
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::write_private;
use agentdrome_transport::Request;
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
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
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub port: u16,
    web: String,
    cli: String,
}
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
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
async fn authorized(State(endpoint): State<Endpoint>, req: HttpRequest, next: Next) -> Response {
    let path = req.uri().path();
    let cli = path == "/internal";
    let expected = if cli { &endpoint.cli } else { &endpoint.web };
    let supplied = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if cli && req.headers().contains_key(header::ORIGIN)
        || !supplied.is_some_and(|s| bool::from(expected.as_bytes().ct_eq(s.as_bytes())))
    {
        return reply(Err(Fault::new(
            "unauthorized",
            "Sign in to the local console",
        )));
    }
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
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
async fn cli(State(app): State<Arc<App>>, Json(req): Json<Request>) -> Response {
    reply(app.dispatch(req, true).await)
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
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = tcp.local_addr()?.port();
    let endpoint = Endpoint {
        port,
        cli: token(),
        web: token(),
    };
    let peer_addr = app.network.start(peers, app.clone()).await?;
    let api = Router::new()
        .route("/api/v1/snapshot", get(snapshot))
        .route("/api/v1/audit", get(audit))
        .route("/api/v1/invoke", post(invoke))
        .route("/api/v1/confirm", post(confirm))
        .route("/internal", post(cli))
        .route_layer(middleware::from_fn_with_state(endpoint.clone(), authorized));
    let mut router = api
        .route(
            "/gateway/:id/*path",
            get(relay::forward).post(relay::forward),
        )
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state(app.clone());
    let web = match web {
        Some(path) => path,
        None => default_web(&std::env::current_exe()?),
    };
    if web.is_dir() {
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
    worker::start(app, port);
    eprintln!(
        "Agentdrome listening on http://127.0.0.1:{port} (use 'agentdrome ui' for the private link)"
    );
    if let Some(addr) = peer_addr {
        eprintln!("Agentdrome peer listener wss://{addr}")
    }
    axum::serve(tcp, router)
        .with_graceful_shutdown(shutdown())
        .await?;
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
