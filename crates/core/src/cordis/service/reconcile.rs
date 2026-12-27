//! Change only the authorized services of an already verified generation.
use super::{CordisService, START, stale, unavailable};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::json;
use std::sync::atomic::Ordering;

impl CordisService {
    pub(super) fn live(&self) -> Outcome<()> {
        if self.slot.closed.load(Ordering::Acquire)
            || self.activation.draining.load(Ordering::Acquire)
        {
            return Err(stale());
        }
        if !self.activation.bridge.running() {
            return Err(unavailable());
        }
        Ok(())
    }

    /// The last acknowledged subset in declaration order. Never expose a
    /// pending grant while the runtime is still reconciling the old set.
    pub fn ready(&self) -> Outcome<Vec<String>> {
        self.live()?;
        match &self.activation.bindings {
            Some(bindings) => bindings.ready(),
            None => Ok(self.activation.scope.capabilities.clone()),
        }
    }

    /// To replace an implementation under the same name, withdraw that name
    /// first and await this receipt before publishing the next revision.
    pub async fn reconcile(&self, revision: u64, services: Vec<String>) -> Outcome<Vec<String>> {
        let activation = &self.activation;
        let _active = activation.gate.try_read().map_err(|_| stale())?;
        self.live()?;
        let bindings = activation.bindings.as_ref().ok_or_else(|| {
            Fault::new(
                "cordis_invalid_state",
                "This mount has no service declarations",
            )
        })?;
        let _events = match &activation.events {
            Some(events) => Some(events.transition.lock().await),
            None => None,
        };
        let (original, next) = bindings.prepare(&activation.scope, revision, &services)?;
        let mut params = activation.scope.address();
        params["revision"] = json!(revision.to_string());
        params["services"] = json!(services);
        let mut expected = activation.scope.address();
        expected["plugin"] = json!(activation.plugin.id);
        expected["status"] = json!("ready");
        next.receipt(&mut expected);
        let ready = next.ready.clone();
        if let Some(events) = &activation.events {
            events.drain().await?;
        }
        activation
            .bridge
            .change("reconcile", params, START, Some(&expected), || {
                self.live()?;
                bindings.withdraw(original, next)
            })
            .await?;
        self.live()?;
        bindings.publish();
        Ok(ready)
    }
}
