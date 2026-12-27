//! Tie resources to the graph's exact owner and activation, not a plugin
//! name. A replacement never inherits handles from the preceding generation.
use super::{
    Lifecycle, ServiceKey,
    graph::{Address, Change},
    resources::{Cleanup, Registration, Resources},
};
use agentdrome_contracts::{Fault, Outcome};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

type ResultSignal = watch::Receiver<Option<Outcome<()>>>;
type Draining = Arc<Mutex<BTreeMap<Address, ResultSignal>>>;

#[derive(Clone, Default)]
pub(super) struct Owners {
    live: Resources,
    draining: Draining,
}

struct Retired {
    address: Address,
    cleanup: Cleanup,
    done: watch::Sender<Option<Outcome<()>>>,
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
                if !cleanup.is_empty() {
                    let address = change.key.address();
                    let (done, receiver) = watch::channel(None);
                    self.owners
                        .draining
                        .lock()
                        .unwrap()
                        .insert(address.clone(), receiver);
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
            let draining = self.owners.draining.clone();
            // Only a service running in the host runtime can obtain a
            // registration. No permanent worker, including in CLI mode.
            tokio::spawn(async move {
                for item in work {
                    let result = item.cleanup.finish().await;
                    let mut pending = draining.lock().unwrap();
                    pending.remove(&item.address);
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
                let pending = self.owners.draining.lock().unwrap();
                match pending.get(&address) {
                    None => {
                        graph.retain(key);
                        return match self.owners.live.get(key, generation) {
                            Some(handle) => Ok(handle),
                            None => self.owners.live.activate(key, generation),
                        };
                    }
                    Some(receiver) => receiver.clone(),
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
