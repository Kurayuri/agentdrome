//! Rebuild from the current registry, never from a cached call or grant.
use super::*;
use crate::registry::{Plugin, Registry, Verified};

pub(in crate::scripts) fn targets(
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

type Admission<'a> = &'a (dyn Fn(uuid::Uuid) -> Outcome<()> + Send + Sync);

pub(super) async fn one(
    core: &Core,
    registry: &Registry,
    id: &str,
    admit: Option<Admission<'_>>,
) -> Outcome<Value> {
    let host = &core.scripts;
    let epoch = registry.generation;
    host.current(epoch)?;
    let selected = registry
        .plugin(id)
        .ok()
        .filter(|p| p.info.enabled && p.info.execution == Some(ExecutionKind::Cordis));
    // Explicit retries cannot create a lane, revive a disabled component, or
    // probe a CLI-only host. Only the service monitor can discover plugins.
    if admit.is_some() && selected.is_none() {
        return Err(stale());
    }
    let lane = if admit.is_some() {
        host.workers
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(stale)?
    } else {
        host.worker(id)?
    };
    let mut worker = lane.lock().await;
    host.current(epoch)?;
    let Some(plugin) = selected else {
        let result = worker.close().await;
        host.published.update(id, &worker);
        let mut lanes = host.workers.lock().unwrap();
        if Arc::strong_count(&lane) == 2 && host.current(epoch).is_ok() {
            lanes.remove(id);
        }
        result?;
        return Ok(Value::Null);
    };
    let result = update(core, registry, plugin, &mut worker, admit).await;
    host.published.update(id, &worker);
    result
}

async fn update(
    core: &Core,
    registry: &Registry,
    plugin: &Plugin,
    worker: &mut Worker,
    admit: Option<Admission<'_>>,
) -> Outcome<Value> {
    let host = &core.scripts;
    let id = plugin.id();
    let epoch = registry.generation;
    if let Some(check) = admit {
        if worker.recovery.generation != epoch || !worker.recovery.retryable() {
            return Err(stale());
        }
        check(worker.recovery.ticket)?;
    }
    let script = match registry.verified(plugin) {
        Ok(Verified::Cordis(script)) if plugin.info.status == "ready" => script,
        _ => {
            worker.recovery.waiting(epoch, Some("plugin_unavailable"));
            worker.retire().await?;
            return Err(stale());
        }
    };
    let now = Instant::now();
    if worker.dead() {
        let failure = Fault::new("cordis_unavailable", "Cordis worker exited");
        worker.failed(epoch, &failure).await;
        return Err(failure);
    }
    let resolver = Resolver {
        registry,
        resident: Some(host),
        grants: &core.grants,
        lifecycle: &core.lifecycle,
        node: &core.node.id,
    };
    let targets = targets(&plugin.info.manifest, worker);
    let mut plans = Vec::new();
    for target in &targets {
        host.current(epoch)?;
        match resolver.plan(plugin, &script, &target.app, &target.instance) {
            Ok(plan) => plans.push(plan),
            Err(_) => worker.remove(target).await?,
        }
    }
    host.current(epoch)?;
    if plans.is_empty() {
        worker.recovery.waiting(epoch, None);
        return Ok(worker.recovery.status(id, 0, Instant::now()));
    }
    if let Some(check) = admit {
        check(worker.recovery.ticket)?;
    }
    if !worker.recovery.begin(epoch, admit.is_some(), now) {
        return Ok(worker.recovery.status(id, worker.len(), now));
    }
    worker.remember(plans.iter().map(|plan| plan.target.clone()).collect());
    for plan in plans {
        host.current(epoch)?;
        if let Err(error) = worker.activate(host, core.store.home(), plan).await {
            // A publication conflict is not a failed mount. Conversely, a
            // concurrent unrelated publication must not hide a real failure.
            if error.code == "conflict" {
                return Err(error);
            }
            worker.failed(epoch, &error).await;
            host.current(epoch)?;
            return Ok(worker.recovery.status(id, worker.len(), Instant::now()));
        }
    }
    host.current(epoch)?;
    if worker.recovery.ready(epoch, Instant::now()) {
        core.lifecycle.metrics.restart(id, ExecutionKind::Cordis);
    }
    if !worker.has_ready_capability() {
        worker.recovery.waiting(epoch, None);
    }
    Ok(worker.recovery.status(id, worker.len(), Instant::now()))
}
