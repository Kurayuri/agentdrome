//! Device-local relay. Its short-lived credentials are scoped to one assigned
//! provider revision and have no authority on the management API or at the hub.
use crate::host::App;
#[cfg(target_os = "linux")]
use crate::host::invalid;
#[cfg(target_os = "linux")]
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_transport::{Delivery, Request};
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
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
pub(crate) fn offline() -> Fault {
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
    #[cfg(target_os = "linux")]
    pub(crate) fn lease(&self, session: &str, p: &Value) -> Outcome<String> {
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

pub async fn forward(
    State(app): State<Arc<App>>,
    Path((id, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(hub) = app.network.hub_session() else {
        return if app.network.hub().is_some() {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        };
    };
    let binding = match app.relay.active(&hub.session_id, &id) {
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
    let (tx, rx) = mpsc::channel::<Delivery>(8);
    let network = app.network.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = tx.closed() => {},
            result = network.call_session(&hub.id, &hub.session_id, req, Some(tx.clone())) => {
                if result.is_err() { let _ = tx.send(Value::Null.into()).await; }
            }
        }
    });
    respond(rx).await
}

pub(super) async fn respond(mut rx: mpsc::Receiver<Delivery>) -> Response {
    let Some(head) = rx.recv().await.and_then(|frame| frame.into_value().ok()) else {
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
        // A slow HTTP client may not have polled the body before withdrawal.
        let chunk = event
            .into_value()
            .ok()
            .and_then(|event| STANDARD.decode(event["chunk"].as_str()?).ok())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn queued(value: Value, valid: Arc<AtomicBool>) -> Delivery {
        Delivery::guarded(
            value,
            Arc::new(move || {
                if valid.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(agentdrome_contracts::Fault::new("forbidden", "revoked"))
                }
            }),
        )
    }

    #[tokio::test]
    async fn reject_headers_still_in_the_http_queue_after_withdrawal() {
        let valid = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel(1);
        tx.send(queued(json!({"status":200}), valid.clone()))
            .await
            .unwrap();
        valid.store(false, Ordering::Release);
        assert_eq!(respond(rx).await.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn abort_a_queued_body_when_the_http_reader_resumes_after_withdrawal() {
        use futures_util::StreamExt;
        let valid = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel(3);
        for value in [
            json!({"status":200,"sse":true}),
            json!({"chunk":STANDARD.encode(b"public")}),
            json!({"chunk":STANDARD.encode(b"withheld")}),
        ] {
            tx.send(queued(value, valid.clone())).await.unwrap();
        }
        drop(tx);
        let response = respond(rx).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), b"public"[..]);
        valid.store(false, Ordering::Release);
        assert!(body.next().await.unwrap().is_err());
        assert!(body.next().await.is_none());
    }
}
