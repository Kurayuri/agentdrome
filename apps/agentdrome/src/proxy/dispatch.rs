//! The host owns the send loop. A policy sees only approved references and
//! may select one route per invocation. Neither the caller nor the controller
//! can turn an ambiguous transport result into a second model request.
mod choice;
use super::{Scope, VerifiedRoute, budget};
use crate::host::App;
use agentdrome_contracts::Invoke;
use agentdrome_transport::Events;
use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

pub(super) struct Request {
    pub app: String,
    pub scope: Scope,
    pub boot: Uuid,
    pub primary: VerifiedRoute,
    pub input: Value,
}

struct Attempt<'a> {
    host: &'a Arc<App>,
    request: &'a Request,
    tx: &'a Events,
    id: Uuid,
}

impl Attempt<'_> {
    /// After dispatch or reservation, client cancellation can only abort
    /// the stream. Always let both local transactions finish. On a host
    /// crash the next boot recovers pending attempts conservatively.
    async fn finish(&self, outcome: &str, reserved: bool, failure: Option<&str>) -> bool {
        let req = self.request;
        let mut input = json!({"boot":req.boot,"attempt":self.id,"outcome":outcome});
        if let Some(stage) = failure {
            input["filter_failure"] = json!(stage);
        }
        let dispatch = Invoke::new("proxy.finish", input).app(&req.app);
        let (result, released) = tokio::join!(self.host.local_service(&dispatch), async {
            if !reserved {
                return true;
            }
            let outcome = match outcome {
                "unsubmitted" | "denied" => "failed",
                _ => outcome,
            };
            budget::finish(self.host, &req.app, req.boot, self.id, outcome).await
        });
        released && result.is_ok_and(|v| v["finished"] == true && v["attempt"] == json!(self.id))
    }

    /// An error here precedes all public frames. Ok(None) is terminal, even
    /// if the adapter did not complete or the client disconnected.
    async fn send(&self, choice: choice::Choice<'_>) -> Result<Option<StatusCode>, StatusCode> {
        let request = self.request;
        if self.tx.is_closed() {
            self.finish("cancelled", false, None).await;
            return Ok(None);
        }
        let route = choice.route;
        let scoped = request.scope.caller.as_ref();
        if let Some(caller) = scoped
            && let Err(error) = caller
                .reserve(
                    self.host,
                    &request.app,
                    request.boot,
                    self.id,
                    route,
                    choice.policy,
                )
                .await
        {
            self.finish("denied", false, None).await;
            return Err(if error.code == "busy" {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::FORBIDDEN
            });
        }
        // A revoked Web grant may have been waiting on a policy or budget
        // check. Close that attempt before handing any body to the adapter.
        if !request.scope.authorized(self.host).await {
            self.finish("denied", scoped.is_some(), None).await;
            return Err(StatusCode::FORBIDDEN);
        }
        let mut input = request.input.clone();
        input["generation"] = json!(request.scope.generation);
        input["provider_id"] = route["provider_id"].clone();
        input["revision"] = route["provider_revision"].clone();
        if choice.retryable {
            input["allow_retry"] = json!(true);
        }
        let wire = choice.wire;
        let invoke = Invoke::new(format!("gateway.local.{wire}"), input).app(&request.app);
        let stream = self.host.gateway(
            &invoke,
            &self.host.core.node.id,
            self.tx.clone(),
            Some(route),
        );
        let result = tokio::select! {
            biased;
            _ = self.tx.closed() => {
                self.finish("cancelled", scoped.is_some(), None).await;
                return Ok(None);
            }
            result = stream => result,
        };
        let Ok(reply) = result else {
            self.finish("unknown", scoped.is_some(), None).await;
            // A null frame terminates an open body with an I/O error, or
            // produces a 502 if headers never arrived.
            let _ = self.tx.send(Value::Null.into()).await;
            return Ok(None);
        };
        if let Some(stage) = reply["filter_failure"].as_str() {
            self.finish("denied", scoped.is_some(), Some(stage)).await;
            // The adapter already sent the public request rejection. A
            // refused event interrupts an open stream without appending a
            // forged application event or a normal EOF.
            if reply["interrupt"] == true {
                let _ = self.tx.send(Value::Null.into()).await;
            }
            return Ok(None);
        }
        let status = reply["status"].as_u64();
        let (outcome, fallback) = match (status, reply["disposition"].as_str()) {
            (Some(502), Some("unsubmitted")) if choice.retryable => {
                ("unsubmitted", Some(StatusCode::BAD_GATEWAY))
            }
            (Some(429), Some("rejected")) if choice.retryable => {
                ("rejected", Some(StatusCode::TOO_MANY_REQUESTS))
            }
            (Some(200..=299), _) => match reply["outcome"].as_str() {
                Some("failed") => ("failed", None),
                Some("cancelled") => ("cancelled", None),
                Some("unknown") => ("unknown", None),
                _ => ("success", None),
            },
            (Some(429 | 500..=599), _) => ("failed", None),
            (Some(400..=499), _) => ("denied", None),
            _ => ("unknown", None),
        };
        if !self.finish(outcome, scoped.is_some(), None).await
            && let Some(code) = fallback
        {
            return Err(code);
        }
        Ok(fallback)
    }
}

impl Request {
    async fn run(&self, host: &Arc<App>, tx: &Events) -> Result<(), StatusCode> {
        let request_id = Uuid::new_v4();
        let mut seen = BTreeSet::new();
        let mut fallback = StatusCode::SERVICE_UNAVAILABLE;
        while seen.len() < 8 && !tx.is_closed() {
            let attempt = Attempt {
                host,
                request: self,
                tx,
                id: Uuid::new_v4(),
            };
            let mut input = json!({
                "boot":self.boot,"generation":self.scope.generation,
                "request_id":request_id,"attempt":attempt.id,"session_hash":self.scope.session_hash
            });
            let grants = if let Some(caller) = &self.scope.caller {
                let authorized = caller
                    .authorized(host, &self.app, &self.primary)
                    .await
                    .map_err(|_| StatusCode::FORBIDDEN)?;
                if seen.is_empty() {
                    // Reject invalid commands before reserving scarce slots.
                    // No credential or upstream call is needed for this check.
                    let mut body = self.input.clone();
                    body["protocol"] = self.primary.data["protocol"].clone();
                    body["model"] = self.primary.data["model"].clone();
                    let validation = Invoke::new("gateway.validate", body).app(&self.app);
                    let checked = host
                        .local_service(&validation)
                        .await
                        .map_err(|_| StatusCode::BAD_GATEWAY)?;
                    if checked["valid"] != true {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                }
                input["authorized"] = json!(authorized);
                Some(authorized)
            } else {
                None
            };
            if tx.is_closed() {
                return Ok(());
            }
            let decision = host
                .local_service(&Invoke::new("proxy.dispatch", input).app(&self.app))
                .await
                .map_err(|_| StatusCode::FORBIDDEN)?;
            if decision["decision"] == "stop" {
                return Err(fallback);
            }
            let Some(choice) =
                choice::validate(&self.primary, &decision, grants.as_deref(), &mut seen)
            else {
                attempt.finish("denied", false, None).await;
                return Err(StatusCode::FORBIDDEN);
            };
            let Some(status) = attempt.send(choice).await? else {
                return Ok(());
            };
            fallback = status;
        }
        Err(fallback)
    }

    pub(super) async fn serve(self, host: Arc<App>, tx: Events) {
        if let Err(status) = self.run(&host, &tx).await {
            let message = match status {
                StatusCode::TOO_MANY_REQUESTS => "Request limit reached",
                StatusCode::FORBIDDEN => "Request not authorized",
                StatusCode::BAD_REQUEST => "Invalid request or model",
                _ => "No route available",
            };
            let error = json!({"error":{"message":message}});
            let _ = tx
                .send(json!({"status":status.as_u16(),"sse":false}).into())
                .await;
            let _ = tx
                .send(json!({"chunk":STANDARD.encode(error.to_string())}).into())
                .await;
        }
    }
}
