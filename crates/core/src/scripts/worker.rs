//! One serial configuration lane per plugin. Each application and instance
//! keeps its own acknowledged proxy set and can be released independently.
use super::{
    plan::{Services, Target},
    *,
};
use agentdrome_contracts::Manifest;

struct Mounted {
    service: Arc<CordisService>,
    generation: u64,
    revision: u64,
    providers: Services,
}

#[derive(Default)]
pub(super) struct Worker {
    identity: Option<(CordisPlugin, Manifest)>,
    scopes: BTreeMap<Target, Mounted>,
}

impl Mounted {
    async fn update(&mut self, next: Services) -> Outcome<()> {
        if self.providers == next {
            self.service.ready()?;
            return Ok(());
        }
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
    pub fn targets(&self) -> impl Iterator<Item = &Target> {
        self.scopes.keys()
    }

    pub async fn remove(&mut self, target: &Target) -> Outcome<()> {
        if let Some(old) = self.scopes.remove(target) {
            old.service.unmount().await?;
        }
        Ok(())
    }

    pub async fn close(&mut self) -> Outcome<()> {
        let mut result = Ok(());
        for (_, mounted) in std::mem::take(&mut self.scopes) {
            result = result.and(mounted.service.unmount().await);
        }
        self.identity = None;
        result
    }

    pub async fn acquire(&mut self, host: &Host, home: &Path, plan: Plan) -> Outcome<Session> {
        host.current(plan.epoch)?;
        if self
            .identity
            .as_ref()
            .is_none_or(|(script, manifest)| script != &plan.plugin || manifest != &plan.manifest)
        {
            self.close().await?;
            host.current(plan.epoch)?;
            self.identity = Some((plan.plugin.clone(), plan.manifest.clone()));
        }
        // A cancelled reconciliation must not leave an unacknowledged proxy
        // set in the live map. Dropping its last handle starts disposal.
        let mounted = if let Some(mut scope) = self.scopes.remove(&plan.target) {
            if let Err(error) = scope.update(plan.providers).await {
                let _ = scope.service.unmount().await;
                return Err(error);
            }
            scope
        } else {
            if self.scopes.len() >= MAX_SCOPES {
                return Err(busy());
            }
            let generation = host.serial()?;
            let service = host
                .supervisor(home)?
                .mount_with_events(&plan.plugin, plan.scope(generation), plan.activation())
                .await?;
            Mounted {
                service: Arc::new(service),
                generation,
                revision: 1,
                providers: plan.providers,
            }
        };
        let session = mounted.handle();
        // A publication can overtake a slow mount. Keep its exact handle
        // for the next reconciliation to reuse or drain under this lane.
        // Never send the obsolete request to it.
        self.scopes.insert(plan.target, mounted);
        host.current(plan.epoch)?;
        Ok(session)
    }
}
