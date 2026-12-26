//! Split the local measurement stream from the application response. Only
//! response frames cross the peer link. The authenticated peer identity is
//! supplied by transport and overrides anything the caller could send.
use crate::host::App;
use agentdrome_contracts::{Fault, Invoke, Outcome};
use agentdrome_transport::Events;
use serde_json::{Value, json};
use tokio::sync::mpsc;

impl App {
    pub async fn gateway(&self, req: &Invoke, peer: &str, events: Events) -> Outcome<Value> {
        let (tx, mut rx) = mpsc::channel::<Value>(8);
        let call = self.core.service(req, peer, Some(tx));
        let pump = async {
            let mut observed = false;
            while let Some(mut frame) = rx.recv().await {
                if let Some(record) = frame.get_mut("observation") {
                    if observed || !record.is_object() {
                        continue;
                    }
                    observed = true;
                    let observe = Invoke::new("telemetry.observe", json!({"record":record.take()}))
                        .app(&req.app);
                    let core = self.core.clone();
                    let source = peer.to_owned();
                    // The application can close as soon as it receives the
                    // final event. Its cancellation must not cancel accounting.
                    tokio::spawn(async move {
                        if let Err(e) = core.service(&observe, &source, None).await {
                            eprintln!("gateway accounting: {}", e.code);
                        }
                    });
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
        Ok(json!({"status":result["status"]}))
    }
}
