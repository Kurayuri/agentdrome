//! Readiness hints for a resident host consumer. A broadcast is only a
//! wake-up. Never deliver an old provider, a stale generation or event data.
mod guard;
use super::{
    ServiceKey,
    graph::{Address, Change, Graph},
    invalidations::Listener,
    resources::Token,
};
use crate::{
    Core, Grants,
    registry::{Lease, Registry},
};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome};
use guard::Provider;
pub use guard::ServiceEventGuard;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::broadcast;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceEvent {
    Ready,
    Lost,
    /// The currently selected read may have changed. Re-query using the
    /// ordinary permission checks. This event carries no data or receipt.
    Invalidated,
}

struct Watch {
    graph: Weak<Mutex<Graph>>,
    address: Address,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(graph) = self.graph.upgrade() {
            graph.lock().unwrap().unwatch(&self.address);
        }
    }
}

fn closed() -> Fault {
    Fault::new("forbidden", "Service subscription is no longer active")
}

/// A handle never keeps the host, the issuing activation or a provider alive.
/// Exactly one listener owns this dependency name in the consumer scope.
pub struct ServiceEvents {
    host: Weak<Core>,
    token: Token,
    caller: ServiceKey,
    target: Address,
    lease: Lease,
    changes: broadcast::Receiver<Change>,
    invalidations: Option<Listener>,
    current: Option<Provider>,
}

impl Drop for ServiceEvents {
    fn drop(&mut self) {
        drop(self.token.retire());
    }
}

fn visible(
    registry: &Registry,
    grants: &Grants,
    graph: &Graph,
    caller: &ServiceKey,
    target: &Address,
) -> Option<Provider> {
    let plugin = registry.plugin(&caller.plugin).ok()?;
    let req = target.request();
    let service = registry.resolve(&req, target.version).ok()?;
    if service.capability.effect != Effect::Read || !service.authorized(plugin, grants) {
        return None;
    }
    let key = ServiceKey::for_request(&target.node, &req, service.provider.id(), target.version);
    let generation = graph.generation(&key, registry.generation)?;
    Some(Provider {
        activation: graph.watched_activation(&key, generation)?,
        generation,
        lease: registry.lease(service.provider.id()),
    })
}

impl Core {
    /// Subscribe on behalf of a trusted resident adapter, never a one-shot
    /// RPC. A missing dependency can be watched, but is not announced unless
    /// the service selected on this target is authorized for this caller.
    pub async fn watch_service(
        self: &Arc<Self>,
        request: &Invoke,
        expected: &str,
        generation: u64,
        dependency: &str,
    ) -> Outcome<ServiceEvents> {
        let resources = self
            .service_resources(request, expected, generation)
            .await?;
        let registry = self.registry.read().await;
        let caller = ServiceKey::for_request(&self.node.id, request, expected, 1);
        let consumer = registry.plugin(expected)?;
        if !consumer
            .info
            .manifest
            .requires
            .iter()
            .any(|id| id == dependency)
            || registry.host_only(dependency)
        {
            return Err(Fault::new("forbidden", "Service notifications unavailable"));
        }
        let target = caller.address().dependency(dependency);
        if registry
            .resolve(&target.request(), target.version)
            .is_ok_and(|selected| {
                selected.capability.effect != Effect::Read
                    || !selected.authorized(consumer, &self.grants)
            })
        {
            return Err(Fault::new("forbidden", "Service notifications unavailable"));
        }
        let life = &self.lifecycle;
        let (changes, current, watch, publisher, invalidations) = {
            let mut graph = life.graph.lock().unwrap();
            if !graph.ready(&caller, generation) {
                return Err(closed());
            }
            life.publish(graph.observe(target.clone(), registry.generation, |addr| {
                registry.projection(&self.grants, addr)
            }));
            if !graph.watch(&target, registry.generation) {
                return Err(Fault::new("busy", "Service watch limit reached"));
            }
            let current = visible(&registry, &self.grants, &graph, &caller, &target);
            let watch = Watch {
                graph: Arc::downgrade(&life.graph),
                address: target.clone(),
            };
            let (publisher, invalidations) = self
                .grants
                .invalidation_target(dependency)
                .then(|| life.invalidations.watch(&target))
                .unzip();
            (
                life.changes.subscribe(),
                current,
                watch,
                publisher,
                invalidations,
            )
        };
        let token = resources.subscription(dependency, move || {
            drop(publisher);
            drop(watch);
            Ok(())
        })?;
        Ok(ServiceEvents {
            host: Arc::downgrade(self),
            token,
            caller,
            target,
            lease: registry.lease(expected),
            changes,
            invalidations,
            current,
        })
    }
}

impl ServiceEvents {
    pub fn active(&self) -> bool {
        self.host.strong_count() > 0 && self.token.active() && self.lease.check().is_ok()
    }

    /// No initial or duplicate event. A lagged receiver consults the current
    /// selection once. If the provider changed twice, its activation number
    /// distinguishes a genuine recovery from a duplicate announcement.
    pub async fn changed(&mut self) -> Outcome<ServiceEvent> {
        loop {
            if !self.active() {
                return Err(closed());
            }
            tokio::select! {
                biased;
                _ = self.lease.revoked() => return Err(closed()),
                dirty = async {
                    match &mut self.invalidations {
                        Some(listener) => listener.changed().await,
                        None => std::future::pending().await,
                    }
                } => dirty.map_err(|_| closed())?,
                signal = self.changes.recv() => match signal {
                    Err(broadcast::error::RecvError::Closed) => return Err(closed()),
                    Ok(change) if change.key.address() != self.target => continue,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                },
            }
            let host = self.host.upgrade().ok_or_else(closed)?;
            let registry = host.registry.read().await;
            let graph = host.lifecycle.graph.lock().unwrap();
            if !self.active() {
                return Err(closed());
            }
            let next = visible(&registry, &host.grants, &graph, &self.caller, &self.target);
            if next != self.current {
                self.current = next;
                return Ok(if self.current.is_some() {
                    ServiceEvent::Ready
                } else {
                    ServiceEvent::Lost
                });
            }
            if let Some(generation) = self.invalidations.as_mut().and_then(Listener::take)
                && self
                    .current
                    .as_ref()
                    .is_some_and(|provider| provider.generation == generation)
            {
                return Ok(ServiceEvent::Invalidated);
            }
        }
    }
}
