//! Trusted program files are copied before discovery. Only the exact bytes
//! whose manifest was reviewed can become an installed executable. Stateful
//! and checker-backed families use their own migration procedures.
use super::{Plugin, Registry, bad, digest};
use crate::{Store, backend::Backend, internal_error, private_dir};
use agentdrome_contracts::{Effect, Fault, Invoke, Manifest, Outcome, Visibility};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempPath};

pub(super) fn installed(home: &Path, hash: &str) -> PathBuf {
    home.join("installed")
        .join(format!("{hash}{}", std::env::consts::EXE_SUFFIX))
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Version {
    pub(super) hash: String,
    pub(super) manifest: Manifest,
}

pub(super) struct Candidate {
    staged: TempPath,
    pub(super) hash: String,
    pub(super) manifest: Manifest,
}
impl Candidate {
    pub(super) async fn stage(
        store: &Store,
        source: &Path,
        expected: Option<&str>,
    ) -> Outcome<Self> {
        if !source.is_file() {
            return Err(bad("Specify a trusted executable file"));
        }
        Self::copy(
            store,
            fs::File::open(source).map_err(internal_error)?,
            expected,
        )
        .await
    }

    /// Discovery and publication use the same staged bytes. A caller that
    /// already pinned an open file need not resolve an external path again.
    pub(super) async fn copy(
        store: &Store,
        source: impl std::io::Read,
        expected: Option<&str>,
    ) -> Outcome<Self> {
        Self::copy_checked(store, source, expected, || Ok(())).await
    }

    pub(super) async fn copy_checked(
        store: &Store,
        mut source: impl std::io::Read,
        expected: Option<&str>,
        admit: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Self> {
        let dir = store.home().join("installed");
        private_dir(&dir).map_err(internal_error)?;
        let mut file = Builder::new()
            .suffix(std::env::consts::EXE_SUFFIX)
            .tempfile_in(&dir)
            .map_err(internal_error)?;
        std::io::copy(&mut source, &mut file).map_err(internal_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))
                .map_err(internal_error)?;
        }
        file.as_file().sync_all().map_err(internal_error)?;
        let staged = file.into_temp_path();
        let hash = digest(&staged)?;
        if expected.is_some_and(|value| value != hash) {
            return Err(Fault::new(
                "conflict",
                "Executable differs from the selected version. Preview again.",
            ));
        }
        admit()?;
        let manifest = Backend::ProcessV1(&staged).discover(store.home()).await?;
        if digest(&staged)? != hash {
            return Err(bad("Executable changed during discovery"));
        }
        Ok(Self {
            staged,
            hash,
            manifest,
        })
    }

    pub(super) fn publish(self, store: &Store) -> Outcome<PathBuf> {
        // Web approval and publication can span separate management requests.
        // Refuse a replaced temporary file or link even after discovery.
        if !fs::symlink_metadata(&self.staged).is_ok_and(|m| m.is_file())
            || digest(&self.staged)? != self.hash
        {
            return Err(Fault::new("conflict", "Staged program changed"));
        }
        let file = installed(store.home(), &self.hash);
        self.staged.persist(&file).map_err(internal_error)?;
        Ok(file)
    }
}

impl Registry {
    pub(crate) async fn inspect(&self, store: &Store, source: &Path) -> Outcome<Value> {
        let candidate = Candidate::stage(store, source, None).await?;
        self.compatible(&candidate.manifest)?;
        Ok(self.report(&candidate))
    }

    fn report(&self, candidate: &Candidate) -> Value {
        self.manifest_report(&candidate.manifest, &candidate.hash)
    }

    pub(super) fn manifest_report(&self, m: &Manifest, hash: &str) -> Value {
        let current = self.plugins.get(&m.id);
        let grants = current
            .map(|p| p.info.grants.as_slice())
            .unwrap_or_default();
        let bindings: Vec<_> = self
            .config
            .bindings
            .iter()
            .filter(|b| b.plugin == m.id)
            .collect();
        let dependencies: Vec<_> = m
            .requires
            .iter()
            .map(|id| {
                let implementations: Vec<_> =
                    self.dependency_providers(id).map(Plugin::id).collect();
                let needs_grant = self
                    .plugins
                    .values()
                    .filter_map(|p| p.info.manifest.find(id))
                    .any(|c| c.visibility != Visibility::Public || c.effect != Effect::Read);
                json!({"capability":id,"available":implementations,"needs_grant":needs_grant,
                "granted":grants.contains(id)})
            })
            .collect();
        let groups: Vec<_> = self
            .groups
            .iter()
            .filter(|g| g.members.iter().any(|id| m.find(id).is_some()))
            .map(|g| json!({"members":g.members,"scope":g.scope,"problem":g.incompatibility(m)}))
            .collect();
        let previous = self.config.manifests.get(&m.id);
        let mut reasons = Vec::new();
        if let Some(conflict) = self.name_conflict(&m.id) {
            reasons.push(conflict);
        }
        if current.is_none_or(|p| p.is_distribution()) || previous.is_none() {
            reasons.push("external_installation_required");
        }
        if m.capabilities.iter().any(|c| {
            c.effect != Effect::Read
                || self.stateful.contains(c.id.as_str())
                || self.group(&c.id).is_some()
        }) {
            reasons.push("use_family_migration");
        }
        if let Some(old) = previous {
            if old.version == m.version {
                reasons.push("version_unchanged");
            }
            if old.permissions != m.permissions || old.requires != m.requires {
                reasons.push("permissions_changed");
            }
            if old.apps != m.apps || old.instances != m.instances {
                reasons.push("scope_changed");
            }
            if old.capabilities != m.capabilities {
                reasons.push("contract_changed");
            }
        }
        if bindings.iter().any(|b| {
            m.find(&b.capability).is_none()
                || (!b.app.is_empty() && !m.apps.is_empty() && !m.apps.contains(&b.app))
                || (!b.instance.is_empty()
                    && !m.instances.is_empty()
                    && !m.instances.contains(&b.instance))
        }) {
            reasons.push("incompatible_binding");
        }
        json!({"manifest":m,"sha256":hash,"dependencies":dependencies,"bindings":bindings,
            "groups":groups,"grants":grants,
            "changes_grants":!grants.is_empty() && self.installed_digest(&m.id).is_some_and(|old|old!=hash),
            "changes_bindings":false,
            "current_version":previous.map(|p|&p.version),"current_sha256":self.config.installed.get(&m.id),
            "in_place":reasons.is_empty(),"reasons":reasons})
    }

    pub(crate) async fn release(
        &mut self,
        store: &Store,
        request: &Invoke,
        preview: Option<&Value>,
    ) -> Outcome<Value> {
        let input = &request.input;
        let id = input["id"]
            .as_str()
            .ok_or_else(|| bad("Missing plugin ID"))?;
        #[cfg(target_os = "linux")]
        self.ensure_standalone_plugin(id)?;
        let current = self.plugin(id)?;
        if self.name_conflict(id).is_some() {
            return Err(bad(
                "Resolve the plugin name conflict before replacing programs",
            ));
        }
        if current.is_distribution() {
            return Err(bad("Upgrade bundled plugins with their distribution"));
        }
        let rollback = request.capability == "plugin.rollback";
        let previous = if rollback {
            Some(
                self.config
                    .previous
                    .get(id)
                    .ok_or_else(|| bad("No retained version for this plugin"))?,
            )
        } else {
            None
        };
        let source = if let Some(previous) = previous {
            installed(store.home(), &previous.hash)
        } else {
            if input["trust"] != true {
                return Err(bad("Only trusted programs can be inspected"));
            }
            PathBuf::from(
                input["path"]
                    .as_str()
                    .ok_or_else(|| bad("Missing program path"))?,
            )
        };
        let expected = previous
            .map(|p| p.hash.as_str())
            .or_else(|| preview.and_then(|p| p["sha256"].as_str()));
        let candidate = Candidate::stage(store, &source, expected).await?;
        #[cfg(target_os = "linux")]
        self.ensure_standalone_program(id, &candidate.hash)?;
        if id != candidate.manifest.id || previous.is_some_and(|p| p.manifest != candidate.manifest)
        {
            return Err(bad("The selected executable does not match this plugin"));
        }
        self.compatible(&candidate.manifest)?;
        let mut report = self.report(&candidate);
        report["rollback"] = json!(rollback);
        report["changes_grants"] = json!(!current.info.grants.is_empty());
        report["next_grants"] = json!([]);
        if !rollback {
            self.verify_executable(current)?;
        }
        let Some(approved) = preview else {
            return Ok(report);
        };
        if &report != approved {
            return Err(Fault::new(
                "conflict",
                "The candidate changed. Preview again.",
            ));
        }
        if report["in_place"] != true {
            return Err(bad(
                "An in-place change requires an ungrouped read-only plugin and unchanged contract, scope and privileges",
            ));
        }
        let version = Version {
            hash: candidate.hash.clone(),
            manifest: candidate.manifest.clone(),
        };
        candidate.publish(store)?;
        self.publish_replacement(store, version)?;
        Ok(report)
    }

    pub(super) fn publish_replacement(&mut self, store: &Store, candidate: Version) -> Outcome<()> {
        let id = candidate.manifest.id.as_str();
        #[cfg(target_os = "linux")]
        self.ensure_standalone_program(id, &candidate.hash)?;
        let current = self.plugin(id)?;
        let mut info = current.info.clone();
        // Grants are approvals of a particular program. A rollback is also a
        // digest change. Do not silently restore previously revoked authority.
        info.grants.clear();
        info.manifest = candidate.manifest.clone();
        info.status = if info.enabled { "ready" } else { "disabled" }.into();
        info.error = None;
        let mut next = self.config.clone();
        next.grants.remove(id);
        let old_hash = next
            .installed
            .insert(id.into(), candidate.hash.clone())
            .ok_or_else(|| bad("Missing installed digest"))?;
        let old_manifest = next
            .manifests
            .insert(id.into(), info.manifest.clone())
            .ok_or_else(|| bad("Missing original manifest"))?;
        // A damaged version is not a valid future rollback target.
        if self.verify_executable(current).is_ok() {
            next.previous.insert(
                id.into(),
                Version {
                    hash: old_hash,
                    manifest: old_manifest,
                },
            );
        } else {
            next.previous.remove(id);
        }
        let id = id.to_owned();
        let exe = installed(store.home(), &candidate.hash);
        self.persist(store, next)?;
        self.plugins
            .insert(id, Plugin::installed(info, exe, candidate.hash));
        Ok(())
    }
}
