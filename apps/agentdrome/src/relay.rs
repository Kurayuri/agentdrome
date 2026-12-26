//! Device-local relay. Its short-lived credentials are scoped to one assigned
//! provider revision and have no authority on the management API or at the hub.
use crate::host::{App, invalid};
use agentdrome_contracts::{Fault, Invoke, Outcome, Role};
use agentdrome_transport::Request;
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Clone)]
struct Binding {
    app: String,
    revision: u64,
    upstream_revision: u64,
    key: String,
}

struct Catalog {
    session: String,
    refreshed: Instant,
    revisions: HashMap<String, u64>,
}
#[derive(Default)]
struct StateData {
    catalog: Option<Catalog>,
    bindings: HashMap<String, Binding>,
}

impl StateData {
    fn current(&self, session: &str, id: &str, rev: u64) -> bool {
        self.catalog.as_ref().is_some_and(|c| {
            c.session == session
                && c.refreshed.elapsed() < Duration::from_secs(20)
                && c.revisions.get(id) == Some(&rev)
        })
    }
}

#[derive(Default)]
pub struct Relay(Mutex<StateData>);

fn offline() -> Fault {
    Fault::new(
        "offline",
        "Start the node service and wait for current hub assignments before launching",
    )
}

impl Relay {
    pub fn renew(&self, session: &str) -> bool {
        let mut state = self.0.lock().unwrap();
        if let Some(c) = state.catalog.as_mut()
            && c.session == session
        {
            c.refreshed = Instant::now();
            return true;
        }
        false
    }
    pub fn refresh(&self, session: String, revisions: HashMap<String, u64>) {
        let mut state = self.0.lock().unwrap();
        if state.catalog.as_ref().is_some_and(|c| c.session != session) {
            state.bindings.clear();
        }
        state
            .bindings
            .retain(|id, b| revisions.get(id) == Some(&b.revision));
        state.catalog = Some(Catalog {
            session,
            refreshed: Instant::now(),
            revisions,
        });
    }
    fn active(&self, session: &str, id: &str) -> Result<Binding, StatusCode> {
        let state = self.0.lock().unwrap();
        let b = state.bindings.get(id).ok_or(StatusCode::UNAUTHORIZED)?;
        state
            .current(session, id, b.revision)
            .then(|| b.clone())
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)
    }
    fn lease(&self, session: &str, p: &Value) -> Outcome<String> {
        let id = p["id"].as_str().ok_or_else(invalid)?;
        let app = p["app"].as_str().ok_or_else(invalid)?;
        let rev = p["revision"].as_u64().ok_or_else(invalid)?;
        let upstream_revision = p["upstream_revision"].as_u64().ok_or_else(invalid)?;
        let mut state = self.0.lock().unwrap();
        if !state.current(session, id, rev) {
            return Err(offline());
        }
        if let Some(b) = state.bindings.get(id)
            && b.app == app
            && b.revision == rev
        {
            return Ok(b.key.clone());
        }
        let key = format!("ad-{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        state.bindings.insert(
            id.to_string(),
            Binding {
                key: key.clone(),
                app: app.into(),
                revision: rev,
                upstream_revision,
            },
        );
        Ok(key)
    }
}

impl App {
    async fn credential(&self, app: &str, id: &str, revision: u64) -> Outcome<Value> {
        let req = Invoke::new("provider.resolve", json!({"id":id,"revision":revision})).app(app);
        let mut provider = self.local_service(&req).await?;
        if provider["assigned"] == true {
            if self.core.node.role != Role::Node {
                return Err(offline());
            }
            let hub = self.network.hub().ok_or_else(offline)?;
            let session = self.network.session_id(hub).ok_or_else(offline)?;
            provider["api_key"] = json!(self.relay.lease(&session, &provider)?);
        }
        if provider["id"] != id
            || provider["revision"] != revision
            || provider["app"] != app
            || !provider["api_key"].is_string()
        {
            return Err(Fault::new(
                "invalid_provider",
                "Provider unavailable for this credential request",
            ));
        }
        Ok(provider)
    }
    pub(crate) async fn native(&self, req: &Request) -> Outcome<Value> {
        let app = req.params["app"].as_str().ok_or_else(invalid)?;
        if req.method == "credential" {
            let id = req.params["id"].as_str().ok_or_else(invalid)?;
            let rev = req.params["revision"].as_u64().ok_or_else(invalid)?;
            return self.credential(app, id, rev).await;
        }
        let mut input = json!({});
        if let Some(id) = req.params["account_id"].as_str() {
            input["account_id"] = json!(id)
        }
        if let Some(id) = req.params["instance_id"].as_str() {
            if input.get("account_id").is_some() || uuid::Uuid::parse_str(id).is_err() {
                return Err(invalid());
            }
            input["instance_id"] = json!(id)
        }
        let mut launch = self
            .local_service(&Invoke::new("runtime.launch", input).app(app))
            .await?;
        if req.params["instance_id"] != launch["instance_id"]
            || !req.params["instance_id"].is_null() && launch["mode"] != "account"
        {
            return Err(invalid());
        }
        if launch["mode"] == "provider" {
            let id = launch["provider_id"].as_str().ok_or_else(invalid)?;
            let rev = launch["revision"].as_u64().ok_or_else(invalid)?;
            launch["provider"] = self.credential(app, id, rev).await?;
        }
        Ok(launch)
    }
}

pub async fn forward(
    State(app): State<Arc<App>>,
    Path((id, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(hub) = app.network.hub().map(str::to_owned) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(session) = app.network.session_id(&hub) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let binding = match app.relay.active(&session, &id) {
        Ok(binding) => binding,
        Err(status) => return status.into_response(),
    };
    let key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()));
    if headers.contains_key("origin")
        || !key.is_some_and(|v| bool::from(v.as_bytes().ct_eq(binding.key.as_bytes())))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Never forward headers, query credentials, or an endpoint from the client.
    let sse = uri
        .query()
        .is_some_and(|q| q.split('&').any(|part| part == "alt=sse"));
    let req = Request::new(
        "forward",
        json!({"app":binding.app,"input":{"provider_id":id,
        "revision":binding.upstream_revision,"path":path,"method":method.as_str(),"sse":sse,"body":STANDARD.encode(body)}}),
    );
    let (tx, rx) = mpsc::channel::<Value>(8);
    let network = app.network.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = tx.closed() => {},
            result = network.call(&hub, req, Some(tx.clone())) => {
                if result.is_err() { let _ = tx.send(Value::Null).await; }
            }
        }
    });
    respond(rx).await
}

pub(super) async fn respond(mut rx: mpsc::Receiver<Value>) -> Response {
    let Some(head) = rx.recv().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let Some(status) = head["status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok())
        .and_then(|s| StatusCode::from_u16(s).ok())
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let stream = futures_util::stream::unfold(rx, |mut rx| async {
        let event = rx.recv().await?;
        let chunk = event["chunk"]
            .as_str()
            .and_then(|c| STANDARD.decode(c).ok())
            .map(Bytes::from)
            .ok_or_else(|| std::io::Error::other("gateway stream interrupted"));
        Some((chunk, rx))
    });
    let mime = if head["sse"] == true {
        "text/event-stream"
    } else {
        "application/json"
    };
    (
        status,
        [("Content-Type", mime), ("Cache-Control", "no-store")],
        Body::from_stream(stream),
    )
        .into_response()
}
