//! Split local measurements from the application response. Only response
//! frames cross the peer link. The host supplies the authenticated node ID.
mod observation;
use crate::host::App;
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome, Visibility};
use agentdrome_transport::Events;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// A cancelled transport stream aborts the dispatch future and kills the
/// plugin. Keep one provisional record in memory, never a second ledger row.
struct Observation<'a> {
    host: &'a App,
    app: &'a str,
    peer: &'a str,
    route: Option<&'a Value>,
    pending: Option<Value>,
    complete: bool,
}

impl Observation<'_> {
    fn submit(&mut self, mut record: Value) {
        if self.complete {
            return;
        }
        self.complete = true;
        self.pending = None;
        if let Some(route) = self.route {
            if !observation::local(&record, route) {
                eprintln!("gateway accounting: invalid_measurement");
                return;
            }
            record["metadata_v2"]["source_ref"] = json!("proxy:local");
        }
        let observe = Invoke::new("telemetry.observe", json!({"record":record})).app(self.app);
        let core = self.host.core.clone();
        let source = self.peer.to_owned();
        // Accounting outlives the application connection. It can only retry
        // the local measurement, never the original model request.
        tokio::spawn(async move {
            if let Err(e) = core.service(&observe, &source, None).await {
                eprintln!("gateway accounting: {}", e.code);
            }
        });
    }
}

impl Drop for Observation<'_> {
    fn drop(&mut self) {
        if let Some(record) = self.pending.take() {
            self.submit(record);
        }
    }
}

impl App {
    pub async fn gateway(
        &self,
        req: &Invoke,
        peer: &str,
        events: Events,
        local: Option<&Value>,
    ) -> Outcome<Value> {
        let (tx, mut rx) = mpsc::channel::<Value>(8);
        // A gateway can emit a final observation and then report a transport
        // error. Drain those frames before propagating its error.
        let call = async {
            Ok(self
                .core
                .stream_checked(req, peer, tx, |cap, plugin, digest| {
                    if let Some(route) = local {
                        let approved = &route["adapter"];
                        if cap.visibility != Visibility::Private
                            || cap.effect != Effect::Write
                            || approved["id"] != plugin.manifest.id
                            || approved["version"] != plugin.manifest.version
                            || approved["digest"] != json!(digest)
                            || !["model-content", "network"]
                                .iter()
                                .all(|name| plugin.manifest.permissions.iter().any(|v| v == name))
                            || !["provider.resolve", "proxy.resolve"]
                                .iter()
                                .all(|grant| plugin.grants.iter().any(|g| g == grant))
                        {
                            return Err(Fault::new("forbidden", "代理实现或授权已改变"));
                        }
                    }
                    Ok(())
                })
                .await)
        };
        let pump = async {
            let mut published_sse = None;
            let mut measured = None;
            let mut possibly_billed = false;
            let mut observation = Observation {
                host: self,
                app: &req.app,
                peer,
                route: local,
                pending: None,
                complete: false,
            };
            while let Some(mut frame) = rx.recv().await {
                if let Some(record) = frame.get_mut("pending_observation") {
                    if !observation.complete && record.is_object() {
                        observation.pending = Some(record.take());
                    }
                    continue;
                }
                if let Some(record) = frame.get_mut("observation") {
                    if record.is_object() {
                        let meta = &record["metadata_v2"];
                        possibly_billed |= meta["tokens_known"] != false;
                        measured = Some(match meta["outcome"].as_str() {
                            Some("success") => "success",
                            Some("failed") => "failed",
                            Some("cancelled") => "cancelled",
                            _ => "unknown",
                        });
                        observation.submit(record.take());
                    }
                    continue;
                }
                let public = if frame["status"].is_u64() {
                    if published_sse.replace(frame["sse"] == true).is_some() {
                        return Err(Fault::new("plugin_protocol", "Duplicate gateway headers"));
                    }
                    json!({"status":frame["status"],"sse":frame["sse"]==true})
                } else if published_sse.is_some() && frame["chunk"].is_string() {
                    json!({"chunk":frame["chunk"].take()})
                } else {
                    return Err(Fault::new("plugin_protocol", "Invalid gateway frame"));
                };
                events
                    .send(public)
                    .await
                    .map_err(|_| Fault::new("cancelled", "Peer closed stream"))?;
            }
            Ok((published_sse, measured, possibly_billed))
        };
        let (result, (published_sse, measured, possibly_billed)) = tokio::try_join!(call, pump)?;
        let result = result?;
        if let Some(route) = local.filter(|_| published_sse.is_none()) {
            // The private retry signal is never forwarded to a peer and can
            // only precede the first response header from the bundled adapter.
            if route["adapter"]["id"] == "gateway"
                && route["adapter"]["digest"].is_null()
                && req.input["allow_retry"] == true
                && !possibly_billed
                && result.get("filter_failure").is_none()
                && (result["disposition"] != "rejected" || measured == Some("failed"))
                && matches!(
                    (result["status"].as_u64(), result["disposition"].as_str()),
                    (Some(502), Some("unsubmitted")) | (Some(429), Some("rejected"))
                )
            {
                return Ok(json!({"status":result["status"],"disposition":result["disposition"]}));
            }
            return Err(Fault::new("plugin_protocol", "Missing gateway response"));
        }
        let mut summary = json!({"status":result["status"]});
        if let (Some(route), Some(stage)) = (local, result.get("filter_failure")) {
            // Raw processor errors never leave the adapter. The only
            // admissible diagnostic is an already approved stage name.
            if route["adapter"]["id"] != "gateway"
                || !route["adapter"]["digest"].is_null()
                || !matches!(stage.as_str(), Some("request" | "privacy" | "event"))
                || !route["filters"]
                    .as_array()
                    .is_some_and(|filters| filters.iter().any(|f| f["stage"] == *stage))
            {
                return Err(Fault::new("plugin_protocol", "Invalid processor result"));
            }
            summary["filter_failure"] = stage.clone();
            summary["interrupt"] = json!(published_sse == Some(true));
        }
        if local.is_some()
            && let Some(outcome) = measured
        {
            summary["outcome"] = json!(outcome);
        }
        Ok(summary)
    }
}
