//! A mounted target owns one listener task. No registry read is awaited by
//! a worker lane: the listener acquires its own guards after publication.
mod delivery;
mod sources;
#[cfg(test)]
mod tests;

use super::{
    plan::{Provider, Services},
    *,
};
use crate::{CordisSubscription, CordisTopic};
use std::sync::{Weak, atomic::AtomicBool};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Events {
    listener: Option<Listener>,
    claimed: Arc<AtomicU64>,
    notice: bool,
    removed: Vec<String>,
}

struct Listener {
    consumer: Provider,
    allowed: Arc<AtomicBool>,
    sub: Arc<OnceLock<CordisSubscription>>,
    task: Option<JoinHandle<()>>,
}

impl Listener {
    fn revoke(&self) {
        self.allowed.store(false, Ordering::Release);
        if let Some(sub) = self.sub.get() {
            sub.revoke();
        }
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl Events {
    pub fn changed(&mut self, before: &Services, after: &Services) {
        self.notice = true;
        self.removed.clear();
        if after.is_empty() {
            self.removed.extend(before.keys().cloned());
        }
    }

    pub fn current(&self, consumer: Option<&Provider>) -> bool {
        self.listener.as_ref().is_some_and(|listener| {
            Some(&listener.consumer) == consumer
                && listener.allowed.load(Ordering::Acquire)
                && listener.sub.get().is_none_or(CordisSubscription::active)
        })
    }

    pub fn interrupted(&self) -> bool {
        // A registration can race the very publication that requested
        // it. Let the normal bounded monitor reconcile the final snapshot.
        self.listener
            .as_ref()
            .is_some_and(|listener| !listener.allowed.load(Ordering::Acquire))
    }

    pub fn claimed(&self, revision: u64) -> bool {
        self.claimed.load(Ordering::Acquire) == revision
    }

    pub async fn stop(&mut self) -> Outcome<()> {
        if let Some(listener) = &mut self.listener {
            listener.revoke();
            // An aborted task may own the unique subscription name. Wait
            // for it to drop before registering its successor.
            if let Some(task) = &mut listener.task {
                let _ = task.await;
                listener.task = None;
            }
            if let Some(sub) = listener.sub.get() {
                // A failed local watch never delivered the pending readiness
                // hint. Keep it for reconciliation until a bridge accepted it.
                self.notice = false;
                self.removed.clear();
                sub.unsubscribe().await?;
            }
        }
        self.listener = None;
        Ok(())
    }

    pub fn start(
        &mut self,
        owner: Weak<Core>,
        service: Arc<CordisService>,
        revision: u64,
        consumer: Provider,
        providers: &Services,
        epoch: u64,
    ) {
        if providers.is_empty() && self.removed.is_empty() {
            return;
        }
        let registration = Request {
            owner,
            service,
            revision,
            epoch,
            consumer: consumer.clone(),
            providers: providers.clone(),
            removed: self.removed.clone(),
            notice: self.notice,
            claimed: self.claimed.clone(),
            allowed: Arc::new(AtomicBool::new(true)),
            sub: Arc::default(),
        };
        self.listener = Some(Listener {
            consumer,
            allowed: registration.allowed.clone(),
            sub: registration.sub.clone(),
            task: Some(tokio::spawn(registration.run())),
        });
    }
}

struct Request {
    owner: Weak<Core>,
    service: Arc<CordisService>,
    revision: u64,
    epoch: u64,
    consumer: Provider,
    providers: Services,
    removed: Vec<String>,
    notice: bool,
    claimed: Arc<AtomicU64>,
    allowed: Arc<AtomicBool>,
    sub: Arc<OnceLock<CordisSubscription>>,
}

impl Request {
    async fn run(self) {
        // Registration can lose a race to publication. Never send an old
        // event in that case; let the new plan choose its own recipients.
        if self.listen().await.is_err() {
            self.allowed.store(false, Ordering::Release);
            if let Some(sub) = self.sub.get() {
                sub.revoke();
            }
        }
    }

    async fn listen(&self) -> Outcome<()> {
        let Some(sources) = self.sources().await? else {
            return Ok(());
        };
        // Only the bridge can consume this revision. A local capacity
        // conflict must not force the JS worker to republish its bindings.
        self.claimed.store(self.revision, Ordering::Release);
        let sub = self
            .service
            .subscribe_checked(self.revision, &sources.topics, sources.check)
            .await?;
        let _ = self.sub.set(sub.clone());
        delivery::run(&sub, sources.listeners, self.notice).await
    }
}

#[cfg(test)]
impl Events {
    pub(super) fn subscription(&self) -> Option<CordisSubscription> {
        self.listener.as_ref()?.sub.get().cloned()
    }
}
