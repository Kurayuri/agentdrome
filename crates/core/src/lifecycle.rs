//! Execution state belongs to the host, never to the persisted intent or to
//! a cloned registry. One-shot processes only hold a slot while they run.
mod drain;
pub(crate) mod events;
pub(crate) use drain::Drain;
pub(crate) mod graph;
mod invalidations;
pub(crate) mod metrics;
mod owners;
pub(crate) mod resources;
use crate::{Grants, registry::Registry};
use agentdrome_contracts::{Call, Invoke};
use graph::{Change, Graph};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ServiceKey {
    pub node: String,
    pub app: String,
    pub instance: String,
    pub plugin: String,
    pub capability: String,
    pub version: u16,
}

impl ServiceKey {
    pub fn for_call(call: &Call, plugin: &str, version: u16) -> Self {
        Self {
            node: call.local_node.clone(),
            app: call.app.clone(),
            instance: call.instance.clone(),
            capability: call.capability.clone(),
            plugin: plugin.into(),
            version,
        }
    }

    pub fn for_request(node: &str, request: &Invoke, plugin: &str, version: u16) -> Self {
        Self {
            node: node.into(),
            app: request.app.clone(),
            instance: request.instance.clone(),
            capability: request.capability.clone(),
            plugin: plugin.into(),
            version,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Availability {
    Ready,
    Waiting,
    Failed,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Execution {
    Idle,
    Running,
    Draining,
    Disposed,
}

#[derive(Serialize)]
pub(crate) struct State {
    plugin: String,
    intent: &'static str,
    availability: Option<Availability>,
    execution: Execution,
    active: usize,
    generation: u64,
}

type Counts = BTreeMap<ServiceKey, BTreeMap<u64, usize>>;

#[derive(Clone)]
pub(crate) struct Lifecycle {
    pub(crate) metrics: metrics::Metrics,
    calls: Arc<Mutex<drain::Admission>>,
    graph: Arc<Mutex<Graph>>,
    changes: broadcast::Sender<Change>,
    invalidations: invalidations::Invalidations,
    owners: owners::Owners,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            calls: Arc::default(),
            graph: Arc::default(),
            changes: broadcast::channel(256).0,
            invalidations: invalidations::Invalidations::default(),
            metrics: Default::default(),
            owners: owners::Owners::default(),
        }
    }
}

#[must_use]
pub(crate) struct Activity<'a> {
    host: &'a Lifecycle,
    key: ServiceKey,
    generation: u64,
}

impl Lifecycle {
    pub fn observe(&self, registry: &Registry, grants: &Grants, key: &ServiceKey) -> u64 {
        let mut graph = self.graph.lock().unwrap();
        self.publish(graph.observe(key.address(), registry.generation, |addr| {
            registry.projection(grants, addr)
        }));
        // Zero has no published resources. An older process snapshot can
        // finish a native call without regaining a live activation.
        graph
            .generation(key, registry.generation)
            .unwrap_or_default()
    }

    pub fn reconcile(&self, old: &Registry, new: &Arc<Registry>, grants: &Grants) {
        let mut graph = self.graph.lock().unwrap();
        self.owners.reset_disabled(old, new);
        self.calls.lock().unwrap().published(new);
        self.publish(graph.update(new.generation, new.affected(old), |addr| {
            new.projection(grants, addr)
        }));
    }

    pub fn state(
        &self,
        key: ServiceKey,
        enabled: bool,
        availability: Availability,
        generation: u64,
    ) -> State {
        let calls = self.calls.lock().unwrap();
        let active = calls
            .counts
            .get(&key)
            .map_or(0, |counts| counts.values().sum());
        let execution = if calls.draining(&key) {
            Execution::Draining
        } else {
            match (enabled, active) {
                (true, 0) => Execution::Idle,
                (true, _) => Execution::Running,
                (false, 0) => Execution::Disposed,
                (false, _) => Execution::Draining,
            }
        };
        State {
            plugin: key.plugin,
            intent: if enabled { "enabled" } else { "disabled" },
            availability: enabled.then_some(availability),
            execution,
            active,
            generation,
        }
    }
}

impl Drop for Activity<'_> {
    fn drop(&mut self) {
        let mut calls = self.host.calls.lock().unwrap();
        let counts = calls.counts.get_mut(&self.key).expect("live invocation");
        let count = counts.get_mut(&self.generation).expect("live generation");
        *count -= 1;
        if *count == 0 {
            counts.remove(&self.generation);
        }
        if counts.is_empty() {
            calls.counts.remove(&self.key);
            calls.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn late_exit_only_releases_its_own_generation_and_scope() {
        let lifecycle = Lifecycle::default();
        let req = Invoke::new("sample.read", Value::Null);
        let key = |node, version| ServiceKey::for_request(node, &req, "sample", version);
        let state = |node, version, enabled| {
            lifecycle.state(key(node, version), enabled, Availability::Ready, 2)
        };
        let registry = Registry::default();
        let grants = Grants::default();
        let old = lifecycle
            .enter(key("here", 1), 1, &registry, &grants, &[])
            .unwrap();
        assert_eq!(state("here", 1, false).execution, Execution::Draining);
        assert_eq!(state("other", 1, true).active, 0);
        assert_eq!(state("here", 2, true).active, 0);
        let new = lifecycle
            .enter(key("here", 1), 2, &registry, &grants, &[])
            .unwrap();
        assert_eq!(state("here", 1, true).active, 2);
        drop(old);
        assert_eq!(state("here", 1, true).active, 1);
        drop(new);
        assert_eq!(state("here", 1, true).execution, Execution::Idle);
        assert!(lifecycle.calls.lock().unwrap().counts.is_empty());
    }
}
