//! Normal replacement is a reversible admission barrier. It is deliberately
//! outside the mutation and publication locks so an unrelated invocation, a
//! callback or an urgent withdrawal can still make progress while it drains.
use super::{Activity, Counts, Lifecycle, ServiceKey};
use crate::{Grants, registry::Registry};
use agentdrome_contracts::{Fault, Outcome};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::timeout};

type Affected = Box<dyn Fn(&ServiceKey) -> bool + Send + Sync>;

struct Barrier {
    affected: Affected,
    wake: Notify,
}

#[derive(Default)]
pub(super) struct Admission {
    pub counts: Counts,
    current: Option<Arc<Registry>>,
    pending: Option<Arc<Barrier>>,
}

impl Admission {
    pub fn published(&mut self, current: &Arc<Registry>) {
        self.current = Some(current.clone());
        if let Some(pending) = self.pending.take() {
            pending.wake.notify_one();
        }
    }

    fn superseded(&self, epoch: u64) -> Option<&Registry> {
        self.current.as_deref().filter(|r| r.generation > epoch)
    }

    pub fn wake(&self) {
        if let Some(pending) = &self.pending {
            pending.wake.notify_one();
        }
    }

    pub fn draining(&self, key: &ServiceKey) -> bool {
        self.pending.as_ref().is_some_and(|b| (b.affected)(key))
    }
}

#[must_use = "hold the admission barrier through publication"]
pub(crate) struct Drain<'a> {
    owner: &'a Lifecycle,
    barrier: Arc<Barrier>,
}

impl Drop for Drain<'_> {
    fn drop(&mut self) {
        let mut admission = self.owner.calls.lock().unwrap();
        if admission
            .pending
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, &self.barrier))
        {
            admission.pending = None;
        }
    }
}

fn stale() -> Fault {
    Fault::new("conflict", "Plugin selection changed. Review again.")
}

impl Lifecycle {
    pub fn enter(
        &self,
        key: ServiceKey,
        generation: u64,
        pinned: &Registry,
        grants: &Grants,
        ancestors: &[String],
    ) -> Outcome<Activity<'_>> {
        let mut calls = self.calls.lock().unwrap();
        // The registry can be pinned long before validation finishes. Do not
        // let a stale root slip through after the barrier has been removed.
        // An unrelated publication does not invalidate a root. Conversely a
        // late optional callback may target the same provider after one of
        // its mandatory dependencies changed. The lease still guards grants.
        if let Some(current) = calls.superseded(pinned.generation)
            && (!current
                .resolve(&key.address().request(), key.version)
                .is_ok_and(|s| s.provider.id() == key.plugin)
                || pinned.selection_changed(current, grants, &key))
        {
            return Err(stale());
        }
        if calls.draining(&key)
            && !calls.counts.keys().any(|parent| {
                // A draining tree can still call its mandatory dependencies.
                // Match the host-owned ancestry and exact target. An unrelated
                // tree cannot borrow another request's admission.
                key.node == parent.node
                    && key.app == parent.app
                    && key.instance == parent.instance
                    && ancestors.contains(&parent.capability)
                    && calls.draining(parent)
            })
        {
            return Err(Fault::new("busy", "Service replacement in progress"));
        }
        *calls
            .counts
            .entry(key.clone())
            .or_default()
            .entry(generation)
            .or_default() += 1;
        Ok(Activity {
            host: self,
            key,
            generation,
        })
    }

    pub fn start_drain(
        &self,
        epoch: u64,
        affected: impl Fn(&ServiceKey) -> bool + Send + Sync + 'static,
    ) -> Outcome<Drain<'_>> {
        let barrier = Arc::new(Barrier {
            affected: Box::new(affected),
            wake: Notify::new(),
        });
        let mut admission = self.calls.lock().unwrap();
        if admission.superseded(epoch).is_some() {
            return Err(stale());
        }
        if admission.pending.is_some() {
            return Err(Fault::new(
                "busy",
                "Another service replacement in progress",
            ));
        }
        admission.pending = Some(barrier.clone());
        Ok(Drain {
            owner: self,
            barrier,
        })
    }
}

impl Drain<'_> {
    pub async fn wait(&self, epoch: u64, limit: Duration) -> Outcome<()> {
        timeout(limit, async {
            loop {
                {
                    let calls = self.owner.calls.lock().unwrap();
                    if calls.superseded(epoch).is_some() {
                        return Err(stale());
                    }
                    if !calls.counts.keys().any(|key| (self.barrier.affected)(key)) {
                        return Ok(());
                    }
                }
                // One waiter per barrier. notify_one retains a permit even
                // if the final caller exited before this future was polled.
                self.barrier.wake.notified().await;
            }
        })
        .await
        .map_err(|_| {
            Fault::new(
                "busy",
                "Active calls did not drain. Previous selection retained.",
            )
        })?
    }
}
