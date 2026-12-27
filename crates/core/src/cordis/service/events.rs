//! One host-issued subscription per negotiated mount revision. No event
//! carries an input object, an invocation identity or callback authority.
mod delivery;
use super::{Bridge, Completion, CordisService, Handle, Ordering, stale};
use crate::cordis::bridge::EventGate;
use agentdrome_contracts::{Fault, Outcome};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CordisTopic {
    #[serde(rename = "service.ready")]
    ServiceReady,
    #[serde(rename = "ledger.updated")]
    LedgerUpdated,
}

fn invalid() -> Fault {
    Fault::new(
        "cordis_invalid_state",
        "No subscription available at this revision",
    )
}

fn denied() -> Fault {
    Fault::new("forbidden", "Cordis subscription is not authorized")
}

#[derive(Default)]
pub(super) struct Subscriptions {
    pub transition: AsyncMutex<()>,
    current: Mutex<Option<CordisSubscription>>,
}

impl Subscriptions {
    fn current(&self) -> Option<CordisSubscription> {
        self.current.lock().unwrap().clone()
    }

    pub fn revoke(&self) {
        if let Some(sub) = self.current() {
            sub.revoke();
        }
    }

    pub async fn drain(&self) -> Outcome<()> {
        if let Some(sub) = self.current() {
            sub.unsubscribe().await?;
        }
        Ok(())
    }
}

struct Subscription {
    plugin: String,
    address: Value,
    revision: u64,
    topics: Vec<CordisTopic>,
    gate: Arc<EventGate>,
    bridge: Weak<Bridge>,
    executor: Handle,
    last: Mutex<u64>,
    pending: Arc<Semaphore>,
    retirement: OnceLock<Completion>,
}

/// A clone represents the same subscription. Revocation invalidates every
/// clone, and retaining a handle never keeps the worker or scope alive.
#[derive(Clone)]
pub struct CordisSubscription(Arc<Subscription>);

impl CordisService {
    /// For trusted in-process hosts with no additional revocable authority.
    pub async fn subscribe(
        &self,
        revision: u64,
        topics: &[CordisTopic],
    ) -> Outcome<CordisSubscription> {
        self.subscribe_checked(revision, topics, Arc::new(|| Ok(())))
            .await
    }

    /// The host check must be synchronous, nonblocking and non-reentrant.
    /// Repeated subscriptions cannot replace or broaden the original check.
    pub async fn subscribe_checked(
        &self,
        revision: u64,
        topics: &[CordisTopic],
        check: Arc<dyn Fn() -> Outcome<()> + Send + Sync>,
    ) -> Outcome<CordisSubscription> {
        if !matches!(topics, [_] | [_, _]) || topics.len() == 2 && topics[0] == topics[1] {
            return Err(Fault::new(
                "invalid_request",
                "Choose distinct Cordis event topics",
            ));
        }
        let activation = &self.activation;
        let events = activation.events.as_ref().ok_or_else(invalid)?;
        let _active = activation.gate.try_read().map_err(|_| stale())?;
        let _transition = events.transition.lock().await;
        self.live()?;
        if activation
            .bindings
            .as_ref()
            .ok_or_else(invalid)?
            .current_revision()?
            != revision
        {
            return Err(stale());
        }
        check().map_err(|_| denied())?;
        if let Some(previous) = events.current()
            && previous.0.revision == revision
        {
            return if previous.0.topics == topics && previous.active() {
                Ok(previous)
            } else {
                Err(invalid())
            };
        }
        let slot = Arc::downgrade(&self.slot);
        let owner = Arc::downgrade(activation);
        let gate = activation.bridge.event_gate(Arc::new(move || {
            let scope = owner.upgrade().ok_or_else(stale)?;
            if slot
                .upgrade()
                .is_none_or(|s| s.closed.load(Ordering::Acquire))
                || scope.draining.load(Ordering::Acquire)
                || !scope.bridge.running()
                || scope
                    .bindings
                    .as_ref()
                    .ok_or_else(invalid)?
                    .current_revision()?
                    != revision
            {
                return Err(stale());
            }
            check()
        }));
        let mut address = activation.scope.address();
        address["revision"] = json!(revision.to_string());
        address["subscription"] = json!(uuid::Uuid::new_v4().to_string());
        let sub = CordisSubscription(Arc::new(Subscription {
            plugin: activation.plugin.id.clone(),
            address,
            revision,
            topics: topics.to_vec(),
            gate,
            bridge: Arc::downgrade(&activation.bridge),
            executor: self.slot.executor.clone(),
            last: Mutex::new(0),
            pending: Arc::new(Semaphore::new(1)),
            retirement: OnceLock::new(),
        }));
        let mut params = sub.0.address.clone();
        params["topics"] = json!(topics);
        let reply = sub.queue("subscribe", &params)?;
        *events.current.lock().unwrap() = Some(sub.clone());
        sub.receive(reply, params, "subscribed").await?;
        Ok(sub)
    }
}
