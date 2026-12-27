//! One host-owned path through a pinned registry. No identifiers, phase,
//! target, deadline or authorizations are accepted from a callback.
use crate::registry::{Lease, Plugin, Registry, bad};
use agentdrome_contracts::{Call, Fault, Outcome};
use std::time::Duration;
use tokio::{sync::mpsc, time::Instant};
use uuid::Uuid;

pub(super) struct Context<'a> {
    pub plugin: &'a Plugin,
    pub call: &'a Call,
    pub lease: Lease,
    pub deadline: Instant,
    pub generation: u64,
    pub path: Vec<String>,
    pub id: Uuid,
    pub parent: Option<Uuid>,
    #[cfg(target_os = "linux")]
    pub audit: Option<&'a super::audit::Trace<'a>>,
    #[cfg(target_os = "linux")]
    pub ancestor: Option<&'a Context<'a>>,
    #[cfg(target_os = "linux")]
    pub required: std::sync::OnceLock<super::script::Required>,
    pub trusted_caller: bool,
}

impl<'a> Context<'a> {
    pub fn root(registry: &Registry, plugin: &'a Plugin, call: &'a Call, streaming: bool) -> Self {
        let seconds = if streaming { 600 } else { 90 };
        Self {
            plugin,
            call,
            lease: registry.lease(plugin.id()),
            deadline: Instant::now() + Duration::from_secs(seconds),
            generation: registry.generation,
            path: vec![call.capability.clone()],
            id: Uuid::new_v4(),
            parent: None,
            #[cfg(target_os = "linux")]
            audit: None,
            #[cfg(target_os = "linux")]
            ancestor: None,
            #[cfg(target_os = "linux")]
            required: Default::default(),
            trusted_caller: false,
        }
    }

    pub fn child<'b>(
        &'b self,
        plugin: &'b Plugin,
        call: &'b Call,
        maximum: Option<Duration>,
    ) -> Outcome<Context<'b>> {
        if self.path.len() >= 8 || self.path.contains(&call.capability) {
            #[cfg(target_os = "linux")]
            super::audit::blocked(
                self,
                if self.path.len() >= 8 {
                    super::audit::Block::Depth
                } else {
                    super::audit::Block::Cycle
                },
            );
            return Err(bad("Cyclic plugin dependency or depth limit exceeded"));
        }
        self.lease.include(plugin.id())?;
        let mut path = self.path.clone();
        path.push(call.capability.clone());
        Ok(Context {
            plugin,
            call,
            lease: self.lease.clone(),
            deadline: maximum
                .and_then(|d| Instant::now().checked_add(d))
                .map_or(self.deadline, |cap| self.deadline.min(cap)),
            generation: self.generation,
            path,
            id: Uuid::new_v4(),
            parent: Some(self.id),
            #[cfg(target_os = "linux")]
            audit: self.audit,
            #[cfg(target_os = "linux")]
            ancestor: Some(self),
            #[cfg(target_os = "linux")]
            required: Default::default(),
            trusted_caller: self.plugin.is_distribution(),
        })
    }

    pub fn check(&self, registry: &Registry) -> Outcome<()> {
        if self.generation != registry.generation {
            return Err(Fault::new("conflict", "Call registry changed"));
        }
        self.lease.check()?;
        if Instant::now() >= self.deadline {
            return Err(deadline());
        }
        Ok(())
    }
}

pub(super) fn deadline() -> Fault {
    Fault::new("plugin_timeout", "Plugin deadline exceeded")
}

/// A buffered frame can outlive its producer. Check the entire authorization
/// path after backpressure clears and immediately before public delivery.
pub struct StreamGuard(pub(super) Lease);

impl StreamGuard {
    pub fn check(&self) -> Outcome<()> {
        self.0.check()
    }

    pub async fn publish<T>(&self, tx: &mpsc::Sender<T>, frame: T) -> Outcome<()> {
        let permit = tokio::select! {
            biased;
            _ = self.0.revoked() => return self.check(),
            ready = tx.reserve() => ready.map_err(|_| Fault::new("cancelled", "Peer closed stream"))?,
        };
        self.0.publish(|| permit.send(frame))
    }
}
