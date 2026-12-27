//! One serial configuration lane per plugin. Each application and instance
//! keeps its own acknowledged proxy set and can be released independently.
use super::{events::Events, recovery::Recovery};
use super::{
    plan::{Provider, Services, Target},
    *,
};
use agentdrome_contracts::Manifest;
use std::collections::BTreeSet;
use tokio::time::Instant;

struct Mounted {
    service: Arc<CordisService>,
    generation: u64,
    revision: u64,
    providers: Services,
    updating: bool,
    events: Events,
}

#[derive(Default)]
pub(super) struct Worker {
    identity: Option<(CordisPlugin, Manifest)>,
    scopes: BTreeMap<Target, Mounted>,
    resume: BTreeSet<Target>,
    pub recovery: Recovery,
}

impl Mounted {
    async fn update(&mut self, next: Services) -> Outcome<()> {
        if self.providers == next {
            self.service.ready()?;
            return Ok(());
        }
        self.events.stop().await?;
        self.events.changed(&self.providers, &next);
        let changed = self
            .providers
            .iter()
            .any(|(name, before)| next.get(name).is_some_and(|after| after != before));
        if changed {
            let retained = self
                .providers
                .iter()
                .filter(|&(name, before)| next.get(name) == Some(before))
                .map(|(name, _)| name.clone())
                .collect();
            self.publish(retained).await?;
        }
        self.publish(next.keys().cloned().collect()).await?;
        self.providers = next;
        Ok(())
    }

    async fn subscribe(
        &mut self,
        host: &Host,
        epoch: u64,
        consumer: Option<Provider>,
    ) -> Outcome<()> {
        if self.events.current(consumer.as_ref()) {
            return Ok(());
        }
        self.events.stop().await?;
        let Some(consumer) = consumer else {
            return Ok(());
        };
        let owner = host.owner.get().cloned().ok_or_else(stale)?;
        host.current(epoch)?;
        // The JS bridge forbids recycling a subscription on the same
        // revision, even when its provider names have not changed.
        if self.events.claimed(self.revision) {
            self.publish(self.providers.keys().cloned().collect())
                .await?;
            host.current(epoch)?;
        }
        self.events.start(
            owner,
            self.service.clone(),
            self.revision,
            consumer,
            &self.providers,
            epoch,
        );
        Ok(())
    }

    async fn publish(&mut self, services: Vec<String>) -> Outcome<()> {
        let revision = self.revision.checked_add(1).ok_or_else(stale)?;
        self.service.reconcile(revision, services).await?;
        self.revision = revision;
        Ok(())
    }

    fn handle(&self) -> Session {
        Session {
            service: self.service.clone(),
            generation: self.generation,
            services: self.providers.keys().cloned().collect(),
            temporary: false,
        }
    }
}

impl Worker {
    pub fn page_activation(&self, target: &Target, capability: &str) -> Option<u64> {
        let scope = self.scopes.get(target)?;
        if scope.updating || self.recovery.admit().is_err() {
            return None;
        }
        scope
            .service
            .ready()
            .ok()?
            .iter()
            .any(|name| name == capability)
            .then_some(scope.generation)
    }

    pub fn targets(&self) -> impl Iterator<Item = &Target> {
        self.scopes.keys().chain(self.resume.iter())
    }

    pub fn len(&self) -> usize {
        self.scopes.len()
    }

    pub fn dead(&self) -> bool {
        self.scopes
            .values()
            .any(|scope| scope.service.ready().is_err())
    }

    pub fn has_ready_capability(&self) -> bool {
        self.scopes
            .values()
            .any(|scope| scope.service.ready().is_ok_and(|ready| !ready.is_empty()))
    }

    pub fn due(&mut self, now: Instant) -> bool {
        self.dead()
            || self
                .scopes
                .values()
                .any(|scope| scope.updating || scope.events.interrupted())
            || self.recovery.tick(now)
    }

    pub async fn remove(&mut self, target: &Target) -> Outcome<()> {
        self.resume.remove(target);
        self.dispose(target).await
    }

    async fn dispose(&mut self, target: &Target) -> Outcome<()> {
        if let Some(old) = self.scopes.get_mut(target) {
            old.updating = true;
            // The slot owns completion, so even a cancelled waiter leaves a
            // handle for its successor to join before it can remount.
            let stop = old.events.stop().await;
            let result = stop.and(old.service.unmount().await);
            self.scopes.remove(target);
            result?;
        }
        Ok(())
    }

    pub async fn retire(&mut self) -> Outcome<()> {
        let mut result = Ok(());
        while let Some(target) = self.scopes.keys().next().cloned() {
            result = result.and(self.dispose(&target).await);
        }
        result
    }

    pub async fn close(&mut self) -> Outcome<()> {
        let result = self.retire().await;
        self.identity = None;
        self.resume.clear();
        self.recovery = Recovery::default();
        result
    }

    pub fn remember(&mut self, targets: BTreeSet<Target>) {
        self.resume = targets;
    }

    pub async fn failed(&mut self, epoch: u64, error: &Fault) {
        self.resume.extend(self.scopes.keys().cloned());
        self.recovery.fail(epoch, &error.code, Instant::now());
        // Disposal of a dead bridge normally fails. Preserve the initiating
        // fault and never let this failure bypass its remaining delay.
        let _ = self.retire().await;
    }

    /// A user request may discover a failure before the service monitor.
    /// Neither that invocation nor its successors can force an early restart.
    pub async fn serve(&mut self, host: &Host, home: &Path, plan: Plan) -> Outcome<Session> {
        let epoch = plan.epoch;
        host.current(epoch)?;
        self.recovery.admit()?;
        if self.dead() {
            let error = Fault::new("cordis_unavailable", "Cordis worker exited");
            self.failed(epoch, &error).await;
            return Err(error);
        }
        let target = plan.target.clone();
        let result = self.activate(host, home, plan).await;
        match &result {
            Ok(_) => {
                self.recovery.ready(epoch, Instant::now());
            }
            Err(error) if !matches!(error.code.as_str(), "busy" | "conflict") => {
                self.resume.insert(target);
                self.failed(epoch, error).await;
            }
            _ => {}
        }
        result
    }

    pub async fn activate(&mut self, host: &Host, home: &Path, plan: Plan) -> Outcome<Session> {
        let target = plan.target.clone();
        let consumer = plan.consumer.clone();
        let epoch = plan.epoch;
        let session = self.acquire(host, home, plan).await?;
        let scope = self.scopes.get_mut(&target).ok_or_else(stale)?;
        scope.updating = true;
        let result = scope.subscribe(host, epoch, consumer).await;
        scope.updating = false;
        result?;
        host.current(epoch)?;
        Ok(session)
    }

    /// Also used for a staged candidate. It must be able to prove readiness
    /// independently of the old release's recovery budget.
    pub async fn acquire(&mut self, host: &Host, home: &Path, plan: Plan) -> Outcome<Session> {
        host.current(plan.epoch)?;
        if self
            .identity
            .as_ref()
            .is_some_and(|(script, manifest)| script != &plan.plugin || manifest != &plan.manifest)
        {
            self.close().await?;
            host.current(plan.epoch)?;
        }
        if self.identity.is_none() {
            self.identity = Some((plan.plugin.clone(), plan.manifest.clone()));
        }
        // An interrupted update cannot be reused with a partially published
        // set of proxies. Join the old scope's disposal before replacing it.
        if self.scopes.get(&plan.target).is_some_and(|s| s.updating) {
            self.dispose(&plan.target).await?;
            host.current(plan.epoch)?;
        }
        let session = if let Some(scope) = self.scopes.get_mut(&plan.target) {
            scope.updating = true;
            if let Err(error) = scope.update(plan.providers).await {
                let _ = self.dispose(&plan.target).await;
                return Err(error);
            }
            scope.updating = false;
            scope.handle()
        } else {
            if self.scopes.len() >= MAX_SCOPES {
                return Err(busy());
            }
            let generation = host.serial()?;
            let service = host
                .supervisor(home)?
                .mount_with_events(&plan.plugin, plan.scope(generation), plan.activation())
                .await?;
            let scope = Mounted {
                service: Arc::new(service),
                generation,
                revision: 1,
                providers: plan.providers,
                updating: false,
                events: Events::default(),
            };
            let session = scope.handle();
            self.scopes.insert(plan.target.clone(), scope);
            session
        };
        self.resume.remove(&plan.target);
        // A concurrent publication must not receive the result, but the next
        // reconciliation still owns this handle and can revise or drain it.
        host.current(plan.epoch)?;
        Ok(session)
    }
}

#[cfg(test)]
impl Worker {
    pub(super) fn subscription(&self, target: &Target) -> Option<crate::CordisSubscription> {
        self.scopes.get(target)?.events.subscription()
    }
}
