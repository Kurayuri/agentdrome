//! Split local measurements from the application response. Only response
//! frames cross the peer link. The host supplies the authenticated node ID.
use crate::host::App;
use agentdrome_contracts::{Fault, Invoke, Outcome};
use agentdrome_transport::Events;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// A cancelled transport stream aborts the dispatch future and kills the
/// plugin. Keep one provisional record in memory, never a second ledger row.
struct Observation<'a> {
    host: &'a App,
    app: &'a str,
    peer: &'a str,
    pending: Option<Value>,
    complete: bool,
}

impl Observation<'_> {
    fn submit(&mut self, record: Value) {
        if self.complete {
            return;
        }
        self.complete = true;
        self.pending = None;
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
    pub async fn gateway(&self, req: &Invoke, peer: &str, events: Events) -> Outcome<Value> {
        let (tx, mut rx) = mpsc::channel::<Value>(8);
        // A gateway can emit a final observation and then report a transport
        // error. Drain those frames before propagating its error.
        let call = async { Ok(self.core.service(req, peer, Some(tx)).await) };
        let pump = async {
            let mut observation = Observation {
                host: self,
                app: &req.app,
                peer,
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
                        observation.submit(record.take());
                    }
                    continue;
                }
                let public = if frame["status"].is_u64() {
                    json!({"status":frame["status"],"sse":frame["sse"]==true})
                } else if frame["chunk"].is_string() {
                    json!({"chunk":frame["chunk"].take()})
                } else {
                    return Err(Fault::new("plugin_protocol", "Invalid gateway frame"));
                };
                events
                    .send(public)
                    .await
                    .map_err(|_| Fault::new("cancelled", "Peer closed stream"))?;
            }
            Ok(())
        };
        let (result, ()) = tokio::try_join!(call, pump)?;
        Ok(json!({"status":result?["status"]}))
    }
}
