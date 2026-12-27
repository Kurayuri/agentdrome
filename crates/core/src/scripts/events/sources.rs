//! A live registry grants authority. Neither the plugin's list of handlers
//! nor its declared dependency names grant permission to receive events.
use super::*;
use crate::{ServiceEventGuard, ServiceEvents, ServiceResources};
use agentdrome_contracts::Invoke;

pub(super) struct Sources {
    pub listeners: Vec<ServiceEvents>,
    pub topics: Vec<CordisTopic>,
    pub check: Arc<dyn Fn() -> Outcome<()> + Send + Sync>,
}

struct Guard {
    consumer: ServiceEventGuard,
    provider: Option<ServiceResources>,
    invalidation: Option<ServiceEventGuard>,
}

impl Guard {
    fn check(&self) -> Outcome<()> {
        self.consumer.check()?;
        if self.provider.as_ref().is_some_and(|p| !p.active()) {
            return Err(stale());
        }
        if let Some(guard) = &self.invalidation {
            guard.check()?;
        }
        Ok(())
    }
}

impl Provider {
    fn request(&self) -> Invoke {
        let mut request =
            Invoke::new(&self.key.capability, serde_json::Value::Null).app(&self.key.app);
        request.instance.clone_from(&self.key.instance);
        request.expected_plugin = Some(self.key.plugin.clone());
        request
    }
}

impl Request {
    async fn watch(&self, host: &Arc<Core>, name: &str) -> Outcome<(ServiceEvents, Guard)> {
        let provider = match self.providers.get(name) {
            Some(p) => Some(
                host.service_resources(&p.request(), &p.key.plugin, p.generation)
                    .await?,
            ),
            None => None,
        };
        let watch = host
            .watch_service(
                &self.consumer.request(),
                &self.consumer.key.plugin,
                self.consumer.generation,
                name,
            )
            .await?;
        let invalidation = if provider.is_some() && host.grants.invalidation_target(name) {
            Some(watch.invalidation_guard()?)
        } else {
            None
        };
        let consumer = watch.readiness_guard();
        Ok((
            watch,
            Guard {
                consumer,
                provider,
                invalidation,
            },
        ))
    }

    pub(super) async fn sources(&self) -> Outcome<Option<Sources>> {
        let host = self.owner.upgrade().ok_or_else(stale)?;
        host.scripts.current(self.epoch)?;
        let mut listeners = Vec::new();
        let mut guards = Vec::new();
        let mut topics = vec![CordisTopic::ServiceReady];
        // After losing the final provider the consumer may still listen
        // for readiness, but never for changes to that former provider.
        for name in self.providers.keys().chain(self.removed.iter()) {
            if let Ok((listener, guard)) = self.watch(&host, name).await {
                if guard.invalidation.is_some() && topics.len() == 1 {
                    topics.push(CordisTopic::LedgerUpdated);
                }
                guards.push(guard);
                listeners.push(listener);
            }
        }
        host.scripts.current(self.epoch)?;
        if guards.is_empty() {
            return Ok(None);
        }
        let mode = host.scripts.mode.clone();
        let allowed = self.allowed.clone();
        let check = Arc::new(move || {
            if mode.load(Ordering::Acquire) != SERVER || !allowed.load(Ordering::Acquire) {
                return Err(stale());
            }
            guards.iter().try_for_each(Guard::check)
        });
        Ok(Some(Sources {
            listeners,
            topics,
            check,
        }))
    }
}
