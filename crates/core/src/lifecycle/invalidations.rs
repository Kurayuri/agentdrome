//! A notification only says that an authorized read may have changed. The
//! host tracks one dirty generation per watched address. No request, result,
//! peer identity, receipt or cursor is put on the notification channel.
use super::{Activity, ServiceKey, graph::Address};
use crate::{Grants, registry::Lease};
use agentdrome_contracts::{Call, Outcome};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;

type Publishers = BTreeMap<Address, Weak<watch::Sender<u64>>>;

#[derive(Clone, Default)]
pub(super) struct Invalidations(Arc<Mutex<Publishers>>);

pub(super) struct Listener {
    receiver: watch::Receiver<u64>,
    pending: bool,
}

impl Invalidations {
    // Called under the graph lock, only for addresses retained by a watch.
    // Its release closure holds the sender. A retired consumer that keeps
    // its receiver cannot keep the channel open or pin old graph vertices.
    pub(super) fn watch(&self, address: &Address) -> (Arc<watch::Sender<u64>>, Listener) {
        let mut senders = self.0.lock().unwrap();
        senders.retain(|_, sender| sender.strong_count() > 0);
        let sender = senders
            .get(address)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let sender = Arc::new(watch::channel(0).0);
                senders.insert(address.clone(), Arc::downgrade(&sender));
                sender
            });
        let receiver = sender.subscribe();
        (
            sender,
            Listener {
                receiver,
                pending: false,
            },
        )
    }
}

impl Listener {
    pub(super) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        if !self.pending {
            self.receiver.changed().await?;
            // Keep the notification across cancellation while waiting for
            // a registry read or delivering a simultaneous readiness change.
            self.pending = true;
        }
        Ok(())
    }

    pub(super) fn take(&mut self) -> Option<u64> {
        self.pending.then(|| {
            self.pending = false;
            *self.receiver.borrow_and_update()
        })
    }
}

impl Activity<'_> {
    /// Only the validated, admitted writer may invalidate a read from the
    /// same provider. A restore into an unselected staging plugin is silent.
    pub(crate) fn committed(
        &self,
        grants: &Grants,
        epoch: u64,
        lease: &Lease,
        call: &Call,
        result: &Value,
    ) -> Outcome<()> {
        for read in grants.changed_reads(call, result) {
            let key = ServiceKey {
                capability: read.into(),
                version: 1,
                ..self.key.clone()
            };
            let graph = self.host.graph.lock().unwrap();
            let Some(generation) = graph.generation(&key, epoch) else {
                continue;
            };
            if !graph.ready(&key, generation) {
                continue;
            }
            let publishers = self.host.invalidations.0.lock().unwrap();
            if let Some(sender) = publishers.get(&key.address()).and_then(Weak::upgrade) {
                lease.publish(|| sender.send_replace(generation))?;
            }
        }
        Ok(())
    }
}
