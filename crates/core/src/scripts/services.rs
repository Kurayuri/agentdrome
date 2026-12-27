//! Start only for a serving host. The monitor waits for durable changes,
//! and never holds a registry lock over a process launch or shutdown.
use super::{plan::Target, *};
use crate::registry::{Registry, Verified};
use agentdrome_contracts::ExecutionKind;
use futures_util::{StreamExt, stream};
use std::{collections::BTreeSet, sync::Weak};
use tokio::task::JoinHandle;

#[must_use]
pub struct ScriptServices {
    core: Weak<Core>,
    monitor: Option<JoinHandle<()>>,
}

impl Core {
    pub fn start_script_services(self: &Arc<Self>) -> ScriptServices {
        let host = &self.scripts;
        let weak = Arc::downgrade(self);
        let monitor = host
            .mode
            .compare_exchange(CLI, SERVER, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| tokio::spawn(run(weak.clone(), host.changes.clone())));
        ScriptServices {
            core: weak,
            monitor,
        }
    }
}

impl ScriptServices {
    fn stop(&mut self) -> Option<Arc<Core>> {
        self.monitor.take()?.abort();
        let core = self.core.upgrade()?;
        core.scripts.mode.store(STOPPED, Ordering::Release);
        Some(core)
    }

    pub async fn shutdown(mut self) -> Outcome<()> {
        if let Some(core) = self.stop() {
            let workers = std::mem::take(&mut *core.scripts.workers.lock().unwrap());
            let mut result = Ok(());
            for (_, worker) in workers {
                result = result.and(worker.lock().await.close().await);
            }
            if let Some(Ok(runtime)) = core.scripts.runtime.get() {
                result = result.and(runtime.shutdown().await);
            }
            return result;
        }
        Ok(())
    }
}

impl Drop for ScriptServices {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run(owner: Weak<Core>, mut changes: watch::Receiver<u64>) {
    loop {
        changes.borrow_and_update();
        let Some(core) = owner.upgrade() else { break };
        reconcile_enabled(&core).await;
        drop(core);
        if changes.changed().await.is_err() {
            break;
        }
    }
}

async fn reconcile_enabled(core: &Core) {
    let registry = core.registry.pin().await;
    let mut ids: BTreeSet<_> = core
        .scripts
        .workers
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    ids.extend(
        registry
            .plugins
            .iter()
            .filter(|(_, p)| p.info.enabled && p.info.execution == Some(ExecutionKind::Cordis))
            .map(|(id, _)| id.clone()),
    );
    let registry = &*registry;
    stream::iter(ids)
        .for_each_concurrent(8, |id| async move {
            let _ = reconcile(core, registry, &id).await;
        })
        .await;
}

async fn reconcile(core: &Core, registry: &Registry, id: &str) -> Outcome<()> {
    let host = &core.scripts;
    host.current(registry.generation)?;
    let lane = host.worker(id)?;
    let mut worker = lane.lock().await;
    host.current(registry.generation)?;
    let selected = registry
        .plugin(id)
        .ok()
        .filter(|p| {
            p.info.enabled
                && p.info.status == "ready"
                && p.info.execution == Some(ExecutionKind::Cordis)
        })
        .and_then(|p| match registry.verified(p) {
            Ok(Verified::Cordis(script)) => Some((p, script)),
            _ => None,
        });
    let Some((plugin, script)) = selected else {
        let result = worker.close().await;
        // A re-enable may have been published while disposal was awaiting
        // effects. A request already queued on this lane must never race a
        // second lane for the same plugin and process.
        let mut lanes = host.workers.lock().unwrap();
        if Arc::strong_count(&lane) == 2 && host.current(registry.generation).is_ok() {
            lanes.remove(id);
        }
        return result;
    };
    let targets = targets(&plugin.info.manifest, &worker);
    let resolver = Resolver {
        registry,
        grants: &core.grants,
        lifecycle: &core.lifecycle,
        node: &core.node.id,
    };
    for target in targets {
        host.current(registry.generation)?;
        match resolver.plan(plugin, &script, &target.app, &target.instance) {
            Ok(plan) => {
                worker.acquire(host, core.store.home(), plan).await?;
            }
            Err(_) => worker.remove(&target).await?,
        }
    }
    Ok(())
}

pub(super) fn targets(
    manifest: &agentdrome_contracts::Manifest,
    worker: &Worker,
) -> BTreeSet<Target> {
    // Keep requested wildcard targets live. Only explicitly declared scopes
    // and the default scope are started speculatively, with a hard limit.
    let mut targets: BTreeSet<_> = worker.targets().cloned().collect();
    let apps = if manifest.apps.is_empty() {
        &[String::new()][..]
    } else {
        &manifest.apps
    };
    let instances = if manifest.instances.is_empty() {
        &["default".into()][..]
    } else {
        &manifest.instances
    };
    'scopes: for app in apps {
        for instance in instances {
            if targets.len() >= MAX_SCOPES {
                break 'scopes;
            }
            targets.insert(Target {
                app: app.clone(),
                instance: instance.clone(),
            });
        }
    }
    targets
}
