//! Tie resources to the graph's exact owner and activation, not a plugin
//! name. A replacement never inherits handles from the preceding generation.
use super::{
    Lifecycle, ServiceKey,
    graph::{Address, Change},
    resources::{Cleanup, Registration, Resources},
};
use crate::registry::Registry;
use agentdrome_contracts::{Fault, Outcome};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

// Reserve capacity on activation, including the eventual cleanup result.
// A failed address must not be evicted to make room for an unrelated one.
const MAX_OWNERS: usize = 4096;

enum Slot {
    Live,
    Closing {
        plugin: String,
        result: watch::Receiver<Option<Outcome<()>>>,
        stopped: Option<String>,
    },
}

#[derive(Clone, Default)]
pub(super) struct Owners {
    live: Resources,
    slots: Arc<Mutex<BTreeMap<Address, Slot>>>,
}

struct Retired {
    address: Address,
    cleanup: Cleanup,
    done: watch::Sender<Option<Outcome<()>>>,
}

impl Owners {
    /// Only a subsequent stop and restart acknowledge a failed cleanup. A
    /// rebind, re-enable or unrelated publication cannot silently erase it.
    pub(super) fn reset_disabled(&self, old: &Registry, next: &Registry) {
        let toggled = |id: &str, enabled: bool| {
            old.plugin(id).is_ok_and(|p| p.info.enabled != enabled)
                && next.plugin(id).is_ok_and(|p| p.info.enabled == enabled)
        };
        if !old
            .plugins
            .iter()
            .any(|(id, p)| toggled(id, !p.info.enabled))
        {
            return;
        }
        self.slots.lock().unwrap().retain(|address, slot| {
            let Slot::Closing {
                plugin,
                result,
                stopped,
            } = slot
            else {
                return true;
            };
            if result.borrow().is_none() && result.has_changed().is_ok() {
                return true;
            }
            if stopped.as_deref().is_some_and(|id| toggled(id, true)) {
                return false;
            }
            // If ownership moved, the replacement can also be stopped to
            // acknowledge the failure at this exact logical address.
            if toggled(plugin, false) {
                *stopped = Some(plugin.clone());
            } else if let Ok(owner) = old.resolve(&address.request(), address.version)
                && toggled(owner.provider.id(), false)
            {
                *stopped = Some(owner.provider.id().into());
            }
            true
        });
    }
}

impl Lifecycle {
    /// Called with the graph locked, in the order computed by the graph.
    /// Invalidate all tickets immediately. Run disposers in a separate task
    /// so callers awaiting host operations never hold a lock across an await.
    pub(super) fn publish(&self, changes: Vec<Change>) {
        let mut work = Vec::new();
        for change in changes {
            if !change.ready {
                let cleanup = self.owners.live.retire(&change.key, change.generation);
                let address = change.key.address();
                let mut slots = self.owners.slots.lock().unwrap();
                if cleanup.is_empty() {
                    // An intermediate activation may never have acquired
                    // resources while the preceding one was still closing.
                    if matches!(slots.get(&address), Some(Slot::Live)) {
                        slots.remove(&address);
                    }
                } else {
                    let (done, receiver) = watch::channel(None);
                    slots.insert(
                        address.clone(),
                        Slot::Closing {
                            plugin: change.key.plugin.clone(),
                            result: receiver,
                            stopped: None,
                        },
                    );
                    work.push(Retired {
                        address,
                        cleanup,
                        done,
                    });
                }
            }
            let _ = self.changes.send(change);
        }
        if !work.is_empty() {
            let slots = self.owners.slots.clone();
            // Only a service running in the host runtime can obtain a
            // registration. No permanent worker, including in CLI mode.
            tokio::spawn(async move {
                for item in work {
                    let result = item.cleanup.finish().await;
                    let mut pending = slots.lock().unwrap();
                    if result.is_ok() {
                        pending.remove(&item.address);
                    }
                    item.done.send_replace(Some(result));
                }
            });
        }
    }

    pub(crate) async fn registration(
        &self,
        key: &ServiceKey,
        generation: u64,
    ) -> Outcome<Registration> {
        let address = key.address();
        loop {
            let mut barrier = {
                let mut graph = self.graph.lock().unwrap();
                if !graph.ready(key, generation) {
                    return Err(Fault::new("conflict", "Service activation is not current"));
                }
                let mut slots = self.owners.slots.lock().unwrap();
                match slots.get(&address) {
                    Some(Slot::Closing { result, .. }) => result.clone(),
                    Some(Slot::Live) => {
                        return self.owners.live.get(key, generation).ok_or_else(|| {
                            Fault::new("conflict", "Service activation is not current")
                        });
                    }
                    None => {
                        if slots.len() >= MAX_OWNERS {
                            return Err(Fault::new("busy", "Service resource scope limit reached"));
                        }
                        let handle = self.owners.live.activate(key, generation)?;
                        slots.insert(address, Slot::Live);
                        graph.retain(key);
                        return Ok(handle);
                    }
                }
            };
            barrier
                .wait_for(Option::is_some)
                .await
                .map_err(|_| Fault::new("cleanup_failed", "Cleanup interrupted"))?
                .clone()
                .unwrap()?;
            // A further replacement may have happened while waiting.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::graph::Projection;
    use agentdrome_contracts::Invoke;
    use serde_json::Value;

    #[tokio::test]
    async fn retained_failures_share_a_limit_with_live_owners_without_evicting_them() {
        let lifecycle = Lifecycle::default();
        let observe = |id| {
            let req = Invoke::new(id, Value::Null);
            let key = ServiceKey::for_request("node", &req, "sample", 1);
            let mut graph = lifecycle.graph.lock().unwrap();
            graph.observe(key.address(), 1, |_| Projection {
                selected: Some(key.clone()),
                allowed: true,
                ..Projection::default()
            });
            let generation = graph.generation(&key, 1).unwrap();
            (key, generation)
        };
        let (old, old_generation) = observe("old");
        let live = lifecycle.registration(&old, old_generation).await.unwrap();
        let (new, generation) = observe("new");
        let (_, result) = watch::channel(Some(Err(Fault::new("cleanup_failed", ""))));
        {
            let mut slots = lifecycle.owners.slots.lock().unwrap();
            for i in 1..MAX_OWNERS {
                slots.insert(
                    old.address().dependency(&format!("failed-{i}")),
                    Slot::Closing {
                        plugin: "sample".into(),
                        result: result.clone(),
                        stopped: None,
                    },
                );
            }
        }
        assert_eq!(
            lifecycle
                .registration(&new, generation)
                .await
                .err()
                .unwrap()
                .code,
            "busy"
        );
        assert!(
            lifecycle
                .registration(&old, old_generation)
                .await
                .unwrap()
                .active()
        );
        assert!(live.active());
        assert_eq!(lifecycle.owners.slots.lock().unwrap().len(), MAX_OWNERS);
    }
}
