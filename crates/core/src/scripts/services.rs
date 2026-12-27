//! Service mode only. Sleep on the publication watch when no scripts exist.
//! Each plugin owns one serial lane. A blocked mount or shutdown cannot hold
//! the monitor across the recovery of an unrelated worker.
mod reconcile;
use super::{plan::Target, recovery::Recovery, *};
use agentdrome_contracts::ExecutionKind;
use futures_util::{StreamExt, stream};
pub(super) use reconcile::targets;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Weak};
use tokio::{
    runtime::Handle,
    task::{JoinHandle, JoinSet},
    time::{Duration, Instant, MissedTickBehavior, interval},
};

const PARALLEL: usize = 8;
const CHECK: Duration = Duration::from_millis(250);

#[must_use]
pub struct ScriptServices {
    core: Weak<Core>,
    monitor: Option<JoinHandle<()>>,
    runtime: Handle,
}

impl Core {
    pub fn start_script_services(self: &Arc<Self>) -> ScriptServices {
        let host = &self.scripts;
        let weak = Arc::downgrade(self);
        let _ = host.owner.set(weak.clone());
        let monitor = host
            .mode
            .compare_exchange(CLI, SERVER, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| tokio::spawn(run(weak.clone(), host.changes.clone())));
        ScriptServices {
            core: weak,
            monitor,
            runtime: Handle::current(),
        }
    }

    /// A local snapshot, with no Node probe, registry mutation or lane wait.
    pub fn script_status(&self) -> Value {
        let host = &self.scripts;
        let generation = *host.changes.borrow();
        let mode = match host.mode.load(Ordering::Acquire) {
            CLI => "cli",
            SERVER => "service",
            _ => "stopped",
        };
        let mut plugins = Vec::new();
        if mode == "service" {
            let lanes = host.workers.lock().unwrap().clone();
            let now = Instant::now();
            for (id, lane) in lanes {
                if let Ok(worker) = lane.try_lock()
                    && worker.recovery.generation == generation
                {
                    plugins.push(worker.recovery.status(&id, worker.len(), now));
                } else {
                    let mut pending = Recovery::default();
                    pending.generation = generation;
                    plugins.push(pending.status(&id, 0, now));
                }
            }
        }
        json!({"mode":mode, "generation":generation, "plugins":plugins})
    }

    /// Retry just one enabled service. The caller supplies the authority
    /// check to repeat at admission, after the lane and verified plan exist.
    pub async fn retry_script(
        &self,
        id: &str,
        expected_generation: u64,
        admit: impl Fn(uuid::Uuid) -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let registry = self.registry.pin().await;
        if self.scripts.mode.load(Ordering::Acquire) != SERVER
            || registry.generation != expected_generation
        {
            return Err(stale());
        }
        let status = reconcile::one(self, &registry, id, Some(&admit)).await?;
        self.log(
            &agentdrome_contracts::Invoke::new("plugin.retry", Value::Null),
            id,
            "applied",
            "",
        )
        .map_err(|_| {
            Fault::new(
                "outcome_unknown",
                "Inspect worker status before another retry",
            )
        })?;
        Ok(status)
    }
}

impl ScriptServices {
    fn stop(&mut self) -> Option<JoinHandle<Outcome<()>>> {
        let monitor = self.monitor.take()?;
        let core = self.core.upgrade()?;
        core.scripts.mode.store(STOPPED, Ordering::Release);
        monitor.abort();
        // A dropped server handle or cancelled shutdown waiter must still
        // retire Node timers and subscriptions while the Core remains live.
        Some(self.runtime.spawn(async move {
            let _ = monitor.await;
            let workers = std::mem::take(&mut *core.scripts.workers.lock().unwrap());
            let mut results = stream::iter(workers.into_values())
                .map(|worker| async move { worker.lock().await.close().await })
                .buffer_unordered(PARALLEL);
            let mut result = Ok(());
            while let Some(closed) = results.next().await {
                result = result.and(closed);
            }
            if let Some(Ok(runtime)) = core.scripts.runtime.get() {
                result = result.and(runtime.shutdown().await);
            }
            result
        }))
    }

    pub async fn shutdown(mut self) -> Outcome<()> {
        match self.stop() {
            Some(done) => done.await.map_err(|_| stale())?,
            None => Ok(()),
        }
    }
}

impl Drop for ScriptServices {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run(owner: Weak<Core>, mut changes: watch::Receiver<u64>) {
    let mut jobs = JoinSet::new();
    let mut running = BTreeMap::new();
    let mut pending = BTreeSet::new();
    let mut refresh = true;
    let mut clock = interval(CHECK);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let Some(core) = owner.upgrade() else { break };
        if refresh {
            changes.borrow_and_update();
            let snapshot = core.registry.pin().await;
            pending.clear();
            pending.extend(core.scripts.workers.lock().unwrap().keys().cloned());
            pending.extend(
                snapshot
                    .plugins
                    .values()
                    .filter(|p| p.info.enabled && p.info.execution == Some(ExecutionKind::Cordis))
                    .take(MAX_PLUGINS)
                    .map(|p| p.id().to_owned()),
            );
            refresh = false;
        }
        while jobs.len() < PARALLEL {
            let Some(id) = pending
                .iter()
                .find(|id| !running.values().any(|v| v == *id))
                .cloned()
            else {
                break;
            };
            pending.remove(&id);
            let task = jobs.spawn({
                let core = core.clone();
                let id = id.clone();
                async move {
                    let registry = core.registry.pin().await;
                    let _ = reconcile::one(&core, &registry, &id, None).await;
                }
            });
            running.insert(task.id(), id);
        }
        let watch_workers = !core.scripts.workers.lock().unwrap().is_empty();
        let published = core.scripts.published.clone();
        drop(core);
        tokio::select! {
            change = changes.changed() => {
                if change.is_err() { break; }
                refresh = true;
            }
            capabilities = published.changed() => {
                let Some(core) = owner.upgrade() else { break };
                let snapshot = core.registry.pin().await;
                pending.extend(published::consumers(&snapshot, capabilities));
            }
            Some(result) = jobs.join_next_with_id(), if !jobs.is_empty() => {
                let id = match result {
                    Ok((id, ())) => id,
                    Err(error) => error.id(),
                };
                running.remove(&id);
            }
            _ = clock.tick(), if watch_workers => {
                let Some(core) = owner.upgrade() else { break };
                let now = Instant::now();
                for (id, lane) in &*core.scripts.workers.lock().unwrap() {
                    if let Ok(mut worker) = lane.try_lock() && worker.due(now) {
                        pending.insert(id.clone());
                    }
                }
            }
        }
    }
}
