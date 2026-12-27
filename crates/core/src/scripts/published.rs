//! Last acknowledged resident scopes. A consumer must not take another
//! worker's lane while holding its own. These receipts govern proxy mounts,
//! never permission to invoke a service or to use a previous session.
use super::{Worker, plan::Target};
use crate::registry::Registry;
use agentdrome_contracts::ExecutionKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};
use tokio::sync::Notify;

type Scopes = BTreeMap<Target, (u64, Vec<String>)>;

#[derive(Default)]
struct State {
    workers: BTreeMap<String, Scopes>,
    changed: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Published {
    state: Mutex<State>,
    notify: Notify,
}

impl Published {
    pub fn generation(&self, plugin: &str, target: &Target, name: &str) -> Option<u64> {
        let state = self.state.lock().unwrap();
        let (generation, ready) = state.workers.get(plugin)?.get(target)?;
        ready.iter().any(|id| id == name).then_some(*generation)
    }

    /// Publish a completed lane before waking consumers. Never publish the
    /// temporary scopes of a CLI or a package undergoing a trial mount.
    pub fn update(&self, id: &str, worker: &Worker) {
        let next: Scopes = worker
            .targets()
            .filter_map(|target| Some((target.clone(), worker.acknowledged(target)?)))
            .collect();
        let mut state = self.state.lock().unwrap();
        if state
            .workers
            .get(id)
            .map_or(next.is_empty(), |old| *old == next)
        {
            return;
        }
        let old = state.workers.remove(id).unwrap_or_default();
        for (_, names) in old.values().chain(next.values()) {
            state.changed.extend(names.iter().cloned());
        }
        if !next.is_empty() {
            state.workers.insert(id.to_owned(), next);
        }
        if !state.changed.is_empty() {
            self.notify.notify_one();
        }
    }

    pub async fn changed(&self) -> BTreeSet<String> {
        self.notify.notified().await;
        std::mem::take(&mut self.state.lock().unwrap().changed)
    }
}

/// A changed script can also be a transitive dependency through a native
/// service. Only schedule consumers reached through mandatory edges. The
/// resolver will re-check the selected owner, target and grants per scope.
pub(super) fn consumers(registry: &Registry, mut changed: BTreeSet<String>) -> BTreeSet<String> {
    let mut reverse = BTreeMap::<&str, Vec<_>>::new();
    for plugin in registry.plugins.values().filter(|p| p.info.enabled) {
        for cap in &plugin.info.manifest.capabilities {
            for dependency in &cap.inject {
                reverse
                    .entry(dependency)
                    .or_default()
                    .push((plugin, &cap.id));
            }
        }
    }
    let mut result = BTreeSet::new();
    while let Some(name) = changed.pop_first() {
        for (plugin, provided) in reverse.remove(name.as_str()).into_iter().flatten() {
            if plugin.info.execution == Some(ExecutionKind::Cordis) {
                result.insert(plugin.id().to_owned());
            }
            changed.insert(provided.clone());
        }
    }
    result
}
