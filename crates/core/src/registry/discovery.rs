//! Registration keeps the distribution's reserved names even if files are
//! missing. Neither side of a name conflict is executed.
use super::{
    Bundled, Plugin, Registry, bad,
    program::{Program, Verified},
};
use crate::{Grants, Store, internal_error};
use agentdrome_contracts::{ExecutionKind, Manifest, Outcome, PluginInfo, PluginSource, valid_id};
use futures_util::{StreamExt, stream};

struct Slot {
    id: String,
    source: PluginSource,
    program: Program,
    manifest: Option<Manifest>,
}

impl Slot {
    async fn verify(self, conflict: Option<&'static str>) -> (Self, Outcome<Verified>) {
        let id = &self.id;
        let result = if let Some(code) = conflict {
            Err(bad(if code == "bundled_name_conflict" {
                format!(
                    "外部插件 {id} 与当前发行版同名，已隔离两种实现。请在本机检查绑定、停用并卸载外部插件，保留原数据。"
                )
            } else {
                format!("插件 {id} 保留了同名外部插件的数据。请停服并手动归档 data/{id} 后重启。")
            }))
        } else if self.program.kind() == ExecutionKind::Builtin {
            self.program.verify(self.source)
        } else {
            let program = self.program.clone();
            tokio::task::spawn_blocking(move || program.verify(self.source))
                .await
                .map_err(internal_error)
                .and_then(|checked| checked)
        };
        (self, result)
    }

    async fn identify(
        &mut self,
        checked: Outcome<Verified>,
        store: &Store,
        can_start: bool,
    ) -> Outcome<Manifest> {
        let verified = checked?;
        let m = match self.manifest.take() {
            Some(manifest) => manifest,
            None if can_start => {
                let m = verified.backend()?.discover(store.home()).await?;
                self.program.verify(self.source)?;
                m
            }
            None => return Err(bad("旧登记没有缓存声明。请用原版程序和相同摘要修复登记。")),
        };
        if m.id != self.id {
            return Err(bad("Plugin returned the wrong identity"));
        }
        Ok(m)
    }
}

impl Registry {
    async fn slots(&self, store: &Store, bundled: Vec<Bundled>) -> Outcome<Vec<Slot>> {
        // Keep a conflicting installed registration addressable for explicit
        // disable, unbind and uninstall, without starting discovery.
        let mut slots = bundled
            .into_iter()
            .filter(|b| !self.config.installed.contains_key(&b.manifest.id))
            .map(|b| Slot {
                id: b.manifest.id.clone(),
                source: PluginSource::Distribution,
                program: b.program,
                manifest: Some(b.manifest),
            })
            .collect::<Vec<_>>();
        #[cfg(target_os = "linux")]
        let mut packaged = self.package_programs(store).await?;
        for (id, hash) in &self.config.installed {
            if !valid_id(id) {
                return Err(bad("Invalid registry entry"));
            }
            let single = || Program::installed(store.home(), hash);
            #[cfg(target_os = "linux")]
            let program = packaged.remove(id).unwrap_or_else(single);
            #[cfg(not(target_os = "linux"))]
            let program = single();
            slots.push(Slot {
                id: id.clone(),
                source: PluginSource::Installed,
                program,
                manifest: self.config.manifests.get(id).cloned(),
            });
        }
        Ok(slots)
    }

    pub(super) async fn discover(
        &mut self,
        store: &Store,
        bundled: Vec<Bundled>,
        policy: &Grants,
    ) -> Outcome<bool> {
        let mut cached = false;
        // Bound concurrent hashing. Legacy manifest RPCs stay sequential and
        // run only after a successful check of the installed program.
        let pending = self
            .slots(store, bundled)
            .await?
            .into_iter()
            .map(|slot| {
                let conflict = self.name_conflict(&slot.id);
                slot.verify(conflict)
            })
            .collect::<Vec<_>>();
        let mut checks = stream::iter(pending).buffered(5);
        while let Some((mut slot, verified)) = checks.next().await {
            let enabled = !self.config.disabled.contains(&slot.id);
            let legacy = slot.source == PluginSource::Installed && slot.manifest.is_none();
            let discovered = slot
                .identify(verified, store, enabled && !policy.cached_manifests_only)
                .await
                .and_then(|m| {
                    self.compatible(&m)?;
                    Ok(m)
                });
            let Slot {
                id,
                source,
                program,
                ..
            } = slot;
            if legacy && let Ok(m) = &discovered {
                self.config.manifests.insert(id.clone(), m.clone());
                cached = true;
            }
            let (manifest, status, error) = match discovered {
                Ok(m) => (m, if enabled { "ready" } else { "disabled" }, None),
                Err(e) => (Manifest::new(&id, &id, ""), "failed", Some(e.message)),
            };
            let grants = match source {
                PluginSource::Installed => self
                    .config
                    .grants
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                PluginSource::Distribution
                    if error.is_none() && program.kind() == ExecutionKind::ProcessV1 =>
                {
                    policy
                        .calls
                        .iter()
                        .filter(|(caller, _)| caller == &id)
                        .map(|(_, cap)| cap.clone())
                        .collect()
                }
                PluginSource::Distribution => Vec::new(),
            };
            let info = PluginInfo {
                package_id: None,
                manifest,
                grants,
                missing_grants: vec![],
                builtin: source == PluginSource::Distribution,
                source: Some(source),
                execution: Some(program.kind()),
                enabled,
                status: status.into(),
                error,
            };
            self.plugins.insert(
                id,
                Plugin {
                    info,
                    source,
                    program,
                },
            );
        }
        Ok(cached)
    }
}
