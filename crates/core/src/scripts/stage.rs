//! Hold each affected lane through one atomic package publication. If the
//! caller is cancelled or a candidate fails, only the committed registry may
//! repopulate the lanes. A failed activation never receives a user call.
use super::*;
use crate::{
    lifecycle::Lifecycle,
    registry::{Registry, Verified},
};
use agentdrome_contracts::ExecutionKind;
use tokio::{runtime::Handle, sync::OwnedMutexGuard, task::JoinHandle};

pub(crate) struct Stages<'a> {
    core: &'a Core,
    runtime: Handle,
    replacements: Vec<(OwnedMutexGuard<Worker>, Worker)>,
}

impl Stages<'_> {
    pub fn publish(mut self) {
        for (mut lane, ready) in self.replacements.drain(..) {
            *lane = ready;
        }
    }

    // The caller may disappear during mount, sealing, or the final authorization
    // check. Hold all lanes until disposal has been acknowledged. The refresh
    // can be queued immediately, but no old timer can start before that point.
    fn rollback(&mut self) -> JoinHandle<()> {
        let mut lanes = std::mem::take(&mut self.replacements);
        self.core.registry.refresh_scripts();
        self.runtime.spawn(async move {
            for (_, pending) in lanes.iter_mut().rev() {
                let _ = pending.close().await;
            }
        })
    }

    pub async fn cancel(mut self) {
        if !self.replacements.is_empty() {
            let _ = self.rollback().await;
        }
    }
}

impl Drop for Stages<'_> {
    fn drop(&mut self) {
        if !self.replacements.is_empty() {
            drop(self.rollback());
        }
    }
}

impl Core {
    pub(crate) async fn stage_scripts<'a>(
        &'a self,
        old: &Registry,
        draft: &Registry,
        ids: &[String],
        admit: &(impl Fn() -> Outcome<()> + Sync),
    ) -> Outcome<Stages<'a>> {
        let mut stages = Stages {
            core: self,
            runtime: Handle::current(),
            replacements: vec![],
        };
        let mut ids = ids.iter().collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let prior = old.plugin(id).ok();
            let next = draft.plugin(id).ok();
            if !prior
                .into_iter()
                .chain(next)
                .any(|p| p.info.enabled && p.info.execution == Some(ExecutionKind::Cordis))
            {
                continue;
            }
            let host = &self.scripts;
            let result = async {
                let mut live = host.worker(id)?.lock_owned().await;
                host.current(old.generation)?;
                admit()?;
                let targets = next.map(|p| services::targets(&p.info.manifest, &live));
                let mut pending = std::mem::take(&mut *live);
                // A failed upgrade must not buy additional attempts or
                // implicitly resume a paused component. Preserve wildcard
                // targets in the still-committed lane as well.
                live.recovery = std::mem::take(&mut pending.recovery);
                live.remember(pending.targets().cloned().collect());
                stages.replacements.push((live, pending));
                let (_, pending) = stages.replacements.last_mut().expect("reserved lane");
                pending.close().await?;
                let Some(plugin) = next
                    .filter(|p| p.info.enabled && p.info.execution == Some(ExecutionKind::Cordis))
                else {
                    return Ok(());
                };
                let Verified::Cordis(script) = draft.verified(plugin)? else {
                    return Err(stale());
                };
                let preview = Lifecycle::default();
                let resolver = Resolver {
                    registry: draft,
                    resident: None,
                    grants: &self.grants,
                    lifecycle: &preview,
                    node: &self.node.id,
                };
                for target in targets.into_iter().flatten() {
                    let Ok(mut plan) =
                        resolver.plan(plugin, &script, &target.app, &target.instance)
                    else {
                        continue;
                    };
                    // The isolated graph can never confer live authority. Only
                    // the old epoch is current until the commit below.
                    plan.epoch = old.generation;
                    host.current(old.generation)?;
                    admit()?;
                    if host.mode.load(Ordering::Acquire) == CLI {
                        let service = host
                            .supervisor(self.store.home())?
                            .mount_cli_with_services(
                                &script,
                                plan.scope(host.serial()?),
                                plan.activation(),
                            )
                            .await?;
                        service.unmount().await?;
                    } else {
                        pending.acquire(host, self.store.home(), plan).await?;
                    }
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                stages.cancel().await;
                return Err(error);
            }
        }
        Ok(stages)
    }
}
