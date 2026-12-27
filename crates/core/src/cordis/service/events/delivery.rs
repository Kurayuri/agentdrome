//! Terminal receipts are correlated by the pipe and checked against every
//! identity field here. Cancellation never converts a hint into a retry.
use super::{Completion, CordisSubscription, CordisTopic, Subscription, denied};
use crate::cordis::{
    bridge::{Bridge, busy, protocol},
    deadline,
    service::{DISPOSE, START},
    unavailable,
};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::{oneshot, watch},
    time::timeout,
};

type Reply = oneshot::Receiver<Outcome<Value>>;

struct Cancel<'a>(Option<&'a CordisSubscription>);
impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if let Some(sub) = self.0 {
            sub.revoke();
        }
    }
}

impl Subscription {
    fn receipt(&self, mut params: Value, reply: Value, status: &str) -> Outcome<bool> {
        params["plugin"] = json!(self.plugin);
        params["status"] = json!(status);
        if reply == params {
            return Ok(true);
        }
        if status != "subscribed" {
            params["status"] = json!("ignored");
            if reply == params {
                return Ok(false);
            }
        }
        Err(protocol())
    }

    async fn close(&self, bridge: &Bridge) -> Outcome<()> {
        let reply = bridge
            .request("unsubscribe", self.address.clone(), DISPOSE)
            .await?;
        self.receipt(self.address.clone(), reply, "unsubscribed")?;
        // Do not release a scope if a peer acknowledged removal but never
        // returned the terminal frame for its admitted listener.
        let _drained = timeout(DISPOSE, self.pending.acquire())
            .await
            .map_err(|_| deadline())?
            .map_err(|_| unavailable())?;
        Ok(())
    }

    fn retire(self: &Arc<Self>) -> Completion {
        self.gate.revoke();
        self.retirement
            .get_or_init(|| {
                let (send, done) = watch::channel(None);
                let owner = self.clone();
                self.executor.spawn(async move {
                    let result = if let Some(bridge) = owner.bridge.upgrade() {
                        let result = owner.close(&bridge).await;
                        if result.is_err() {
                            // A wedged listener cannot leave its private worker
                            // alive after the bounded unsubscribe grace period.
                            bridge.abort();
                        }
                        result
                    } else {
                        Ok(())
                    };
                    send.send_replace(Some(result));
                });
                done
            })
            .clone()
    }
}

impl CordisSubscription {
    pub fn active(&self) -> bool {
        self.0.gate.check().is_ok()
    }

    /// Close local delivery immediately. One background task owns the
    /// remote acknowledgement even if every waiting caller is cancelled.
    pub fn revoke(&self) {
        self.0.retire();
    }

    pub async fn unsubscribe(&self) -> Outcome<()> {
        let mut done = self.0.retire();
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| unavailable())?
            .clone()
            .ok_or_else(unavailable)?
    }

    pub(super) fn queue(&self, method: &'static str, params: &Value) -> Outcome<Reply> {
        let bridge = self.0.bridge.upgrade().ok_or_else(unavailable)?;
        let permit = self
            .0
            .pending
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        bridge.notification(method, params.clone(), self.0.gate.clone(), permit)
    }

    pub(super) async fn receive(&self, reply: Reply, params: Value, status: &str) -> Outcome<bool> {
        let mut interrupted = Cancel(Some(self));
        let result = timeout(START, reply)
            .await
            .map_err(|_| deadline())?
            .map_err(|_| unavailable())?;
        self.0.gate.check()?;
        let outcome = match result {
            Ok(reply) => self.0.receipt(params, reply, status),
            Err(error)
                if status == "handled"
                    && matches!(error.code.as_str(), "cordis_invoke_failed" | "cordis_busy") =>
            {
                Err(error)
            }
            Err(error) => return Err(error),
        };
        if outcome.as_ref().is_err_and(|e| e.code == "cordis_protocol") {
            if let Some(bridge) = self.0.bridge.upgrade() {
                bridge.abort();
            }
            return outcome;
        }
        let outcome = self.0.gate.publish(|| outcome)?;
        interrupted.0 = None;
        outcome
    }

    /// Sequences are shared by all topics of a subscription. The host may
    /// coalesce newer hints. It must not replay an admitted notification.
    pub async fn event(&self, topic: CordisTopic, sequence: u64) -> Outcome<bool> {
        if sequence == 0 {
            return Err(Fault::new(
                "invalid_request",
                "Invalid Cordis event sequence",
            ));
        }
        if !self.0.topics.contains(&topic) {
            return Err(denied());
        }
        self.0.gate.check()?;
        let mut params = self.0.address.clone();
        params["sequence"] = json!(sequence.to_string());
        params["type"] = json!(topic);
        let reply = {
            let mut last = self.0.last.lock().unwrap();
            if sequence <= *last {
                return Ok(false);
            }
            let reply = self.queue("event", &params)?;
            *last = sequence;
            reply
        };
        self.receive(reply, params, "handled").await
    }
}
