mod catalog;
mod defaults;
mod diagnostics;
mod management;
mod release;
mod suite;
mod target;
mod web;
pub use catalog::{CatalogEntry, check_manifest};
pub use suite::{Member, Suite};
pub use web::{WebCandidate, WebChange};
#[cfg(test)]
mod tests;
use crate::policy::{Group, Scope};
use crate::{Grants, backend::Backend, internal_error, storage::Store};
use agentdrome_contracts::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn bad(message: impl Into<String>) -> Fault {
    Fault::new("invalid_request", message)
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Settings {
    /// Retain the reservation after unregistering an older external package.
    /// Both implementations would otherwise share the same private directory.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    name_conflicts: BTreeSet<String>,
    #[serde(default)]
    suites: suite::State,
    #[serde(default)]
    previous: BTreeMap<String, release::Version>,
    #[serde(default)]
    initialized: BTreeSet<String>,
    /// Once an authoritative snapshot has moved, changing the route alone
    /// would expose a stale copy. Only a new verified transfer may move it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    migrated: BTreeSet<String>,
    disabled: BTreeSet<String>,
    installed: BTreeMap<String, String>,
    bindings: Vec<Binding>,
    #[serde(default)]
    grants: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    manifests: BTreeMap<String, Manifest>,
}

/// Read the actual persisted format before an offline restore is published.
/// Do not discover programs, repair missing files, or persist new defaults here.
pub(crate) fn recovered_files(raw: &str, policy: &Grants) -> anyhow::Result<BTreeSet<String>> {
    use anyhow::ensure;
    let mut state: Settings = serde_json::from_str(raw)?;
    for (initial, members) in &policy.owners {
        if !policy.builtin_only.contains_key(members[0]) {
            state.extend_family(initial, members)?;
        }
    }
    let mut hashes = BTreeSet::new();
    for (id, hash) in &state.installed {
        ensure!(valid_id(id), "invalid registered plugin ID");
        if let Some(m) = state.manifests.get(id) {
            ensure!(&m.id == id, "inconsistent saved plugin");
            verify(m)?;
        }
        hashes.insert(hash.clone());
    }
    for (id, previous) in &state.previous {
        ensure!(
            state.installed.contains_key(id) && previous.manifest.id == *id,
            "invalid rollback record"
        );
        verify(&previous.manifest)?;
        hashes.insert(previous.hash.clone());
    }
    ensure!(
        hashes
            .iter()
            .all(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid registered digest"
    );
    Ok(hashes)
}

impl Settings {
    fn reserve_names(&mut self, store: &Store, bundled: &[(String, PathBuf)]) -> Outcome<bool> {
        let mut names = BTreeSet::new();
        let mut changed = false;
        for (id, _) in bundled {
            if !valid_id(id) || !names.insert(id) {
                return Err(bad("Invalid or duplicate bundled plugin identifier"));
            }
            if self.installed.contains_key(id) {
                changed |= self.name_conflicts.insert(id.clone());
            } else if self.name_conflicts.contains(id) {
                // Only a confirmed absence is safe. An unreadable directory or
                // dangling symlink still belongs to the previous installation.
                let path = store.home().join("data").join(id);
                if fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    changed |= self.name_conflicts.remove(id);
                }
            }
        }
        Ok(changed)
    }

    /// New optional operations must follow the existing store, even if its
    /// current plugin cannot serve them. A disabled or missing owner is never
    /// a reason to direct a call to a different store.
    fn extend_family(&mut self, initial: &str, members: &[&str]) -> Outcome<bool> {
        let mut owners = self
            .bindings
            .iter()
            .filter(|b| {
                b.app.is_empty()
                    && b.instance.is_empty()
                    && members.contains(&b.capability.as_str())
            })
            .map(|b| b.plugin.as_str());
        let owner = owners.next().unwrap_or(initial);
        if owners.any(|other| other != owner) {
            return Err(bad("Conflicting owners for a stateful capability family"));
        }
        let owner = owner.to_owned();
        let mut added = false;
        for &id in members {
            if self
                .bindings
                .iter()
                .any(|b| b.capability == id && b.app.is_empty() && b.instance.is_empty())
            {
                continue;
            }
            self.bindings.push(Binding {
                capability: id.to_owned(),
                plugin: owner.clone(),
                app: String::new(),
                instance: String::new(),
            });
            added = true;
        }
        Ok(added)
    }
}

#[derive(Clone)]
pub struct Plugin {
    pub info: PluginInfo,
    pub exe: PathBuf,
}
impl Plugin {
    pub(crate) fn backend(&self) -> Backend<'_> {
        Backend::ProcessV1(&self.exe)
    }

    pub fn id(&self) -> &str {
        &self.info.manifest.id
    }
    pub fn capability(&self, id: &str) -> Outcome<&Capability> {
        self.info
            .manifest
            .find(id)
            .ok_or_else(|| bad("Capability is not implemented by this plugin"))
    }
    fn supports(&self, req: &Invoke) -> bool {
        let m = &self.info.manifest;
        m.find(&req.capability).is_some()
            && (m.apps.is_empty() || req.app.is_empty() || m.apps.contains(&req.app))
            && (m.instances.is_empty() || m.instances.contains(&req.instance))
    }
}

#[derive(Clone, Default)]
pub struct Registry {
    pub(crate) plugins: BTreeMap<String, Plugin>,
    config: Settings,
    target_owners: BTreeMap<(&'static str, &'static str), &'static str>,
    serialized: BTreeSet<&'static str>,
    direct: BTreeSet<&'static str>,
    scoped: BTreeSet<&'static str>,
    stateful: BTreeSet<&'static str>,
    builtin_only: BTreeMap<&'static str, &'static str>,
    groups: Vec<Group>,
    suites: &'static [Suite],
    pub generation: u64,
}
fn verify(m: &Manifest) -> Outcome<()> {
    if !valid_id(&m.id)
        || m.protocol != PROTOCOL
        || m.name.is_empty()
        || m.version.is_empty()
        || m.capabilities.is_empty()
        || m.capabilities.len() > 256
        || m.apps
            .iter()
            .chain(&m.instances)
            .chain(&m.requires)
            .any(|v| !valid_id(v))
    {
        return Err(bad("Incompatible plugin manifest or invalid identifier"));
    }
    let mut entries = BTreeSet::new();
    let mut groups = BTreeMap::new();
    if m.navigation.len() > 16
        || m.navigation.iter().any(|e| {
            !entries.insert(&e.id)
                || !e.valid_for(&m.capabilities)
                || groups
                    .insert(&e.group, &e.group_label)
                    .is_some_and(|previous| previous != &e.group_label)
        })
    {
        return Err(bad(
            "Invalid navigation declaration, inconsistent group label or inaccessible capability",
        ));
    }
    let mut ids = BTreeSet::new();
    for cap in &m.capabilities {
        if cap.id.starts_with("plugin.")
            || !valid_id(&cap.id)
            || cap.version != 1
            || !ids.insert(&cap.id)
            || (!cap.resource.is_empty() && !valid_id(&cap.resource))
        {
            return Err(bad(
                "Invalid, duplicated, reserved or incompatible capability",
            ));
        }
        for schema in [&cap.input_schema, &cap.output_schema] {
            if !schema.is_object() || jsonschema::validator_for(schema).is_err() {
                return Err(bad("Invalid capability JSON schema"));
            }
        }
    }
    Ok(())
}
fn digest(exe: &Path) -> Outcome<String> {
    let mut hasher = Sha256::new();
    std::io::copy(
        &mut fs::File::open(exe).map_err(internal_error)?,
        &mut hasher,
    )
    .map_err(internal_error)?;
    Ok(hex::encode(hasher.finalize()))
}
impl Registry {
    fn name_conflict(&self, id: &str) -> Option<&'static str> {
        self.config.name_conflicts.contains(id).then(|| {
            if self.config.installed.contains_key(id) {
                "bundled_name_conflict"
            } else {
                "retained_external_data"
            }
        })
    }

    pub async fn load(
        store: &Store,
        bundled: Vec<(String, PathBuf)>,
        policy: &Grants,
    ) -> Outcome<Self> {
        let mut config: Settings = store
            .get("registry")
            .map_err(internal_error)?
            .unwrap_or_default();
        let mut stateful = BTreeSet::new();
        let mut seeded = config.reserve_names(store, &bundled)?;
        for (initial, members) in &policy.owners {
            if members.is_empty()
                || members
                    .iter()
                    .any(|&id| !valid_id(id) || !stateful.insert(id))
            {
                return Err(bad(
                    "Stateful capability families must be non-empty and disjoint",
                ));
            }
            if policy.builtin_only.contains_key(members[0]) {
                // Seed a fresh family once. Never complete a pre-existing
                // external family, or recreate a missing admission binding.
                if config.name_conflicts.contains(*initial)
                    || config
                        .bindings
                        .iter()
                        .any(|b| members.contains(&b.capability.as_str()))
                    || !config.initialized.insert(format!("builtin@{}", members[0]))
                {
                    continue;
                }
            }
            seeded |= config.extend_family(initial, members)?;
        }
        let mut grouped = stateful.clone();
        for group in &policy.groups {
            if group.members.is_empty()
                || group
                    .members
                    .iter()
                    .any(|&id| !valid_id(id) || !grouped.insert(id))
            {
                return Err(bad("Capability groups must be non-empty and disjoint"));
            }
        }
        for members in &policy.protected_global {
            stateful.extend(members.iter().copied());
        }
        let mut target_owners = BTreeMap::new();
        for &(member, app, id) in &policy.target_owners {
            let Some(group) = policy.groups.iter().find(|g| g.members.contains(&member)) else {
                return Err(bad("Missing protected target group"));
            };
            if group.scope != Scope::Target
                || !valid_id(app)
                || !valid_id(id)
                || target_owners.insert((group.members[0], app), id).is_some()
            {
                return Err(bad("Invalid or duplicate protected target owner"));
            }
        }
        suite::validate(policy.suites)?;
        let mut registry = Self {
            plugins: BTreeMap::new(),
            config,
            target_owners,
            serialized: policy.serialized.clone(),
            stateful,
            builtin_only: policy.builtin_only.clone(),
            direct: policy.direct.clone(),
            scoped: policy.scoped.clone(),
            suites: policy.suites,
            groups: policy.groups.clone(),
            generation: 0,
        };
        let mut candidates = bundled
            .into_iter()
            // Keep the installed registration addressable for an explicit
            // disable, unbind and uninstall. Neither program is discovered.
            .filter(|(id, _)| !registry.config.installed.contains_key(id))
            .map(|(id, path)| (id, path, None))
            .collect::<Vec<_>>();
        for (id, hash) in &registry.config.installed {
            if !valid_id(id) || !valid_id(hash) {
                return Err(bad("Invalid registry entry"));
            }
            candidates.push((
                id.clone(),
                release::installed(store.home(), hash),
                Some(hash.clone()),
            ));
        }
        for (id, path, hash) in candidates {
            if !valid_id(&id) || registry.plugins.contains_key(&id) {
                return Err(bad("Invalid or duplicate plugin identifier"));
            }
            let discovered = async {
                if let Some(code) = registry.name_conflict(&id) {
                    return Err(bad(if code == "bundled_name_conflict" {
                        format!("外部插件 {id} 与当前发行版同名，已隔离两种实现。请在本机检查绑定、停用并卸载外部插件，保留原数据。")
                    } else {
                        format!("插件 {id} 保留了同名外部插件的数据。请停服并手动归档 data/{id} 后重启。")
                    }));
                }
                if let Some(ref hash) = hash
                    && digest(&path)? != *hash
                {
                    return Err(bad("Installed executable was changed"));
                }
                let m = if hash.is_some()
                    && let Some(m) = registry.config.manifests.get(&id)
                {
                    m.clone()
                } else {
                    Backend::ProcessV1(&path).discover(store.home()).await?
                };
                if m.id != id {
                    return Err(bad("Plugin returned the wrong identity"));
                }
                registry.compatible(&m)?;
                Ok(m)
            }
            .await;
            let enabled = !registry.config.disabled.contains(&id);
            let (manifest, status, error) = match discovered {
                Ok(m) => (m, if enabled { "ready" } else { "disabled" }, None),
                Err(e) => (Manifest::new(&id, &id, ""), "failed", Some(e.message)),
            };
            let grants = if hash.is_some() {
                registry
                    .config
                    .grants
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect()
            } else {
                policy
                    .calls
                    .iter()
                    .filter(|(caller, _)| caller == &id)
                    .map(|(_, cap)| cap.clone())
                    .collect()
            };
            let info = PluginInfo {
                manifest,
                grants,
                missing_grants: vec![],
                builtin: hash.is_none(),
                enabled,
                status: status.into(),
                error,
            };
            registry.plugins.insert(id, Plugin { info, exe: path });
        }
        seeded |= registry.seed_defaults(policy)?;
        if seeded {
            store
                .set("registry", &registry.config)
                .map_err(internal_error)?;
        }
        Ok(registry)
    }
    fn compatible(&self, m: &Manifest) -> Outcome<()> {
        verify(m)?;
        if m.capabilities.iter().any(|c| {
            self.host_only(&c.id)
                && c.visibility
                    != if self.scoped.contains(c.id.as_str()) {
                        Visibility::Local
                    } else {
                        Visibility::Private
                    }
        }) {
            return Err(bad("Invalid visibility for a host-managed operation"));
        }
        for p in self.plugins.values() {
            for cap in &m.capabilities {
                if let Some(old) = p.info.manifest.find(&cap.id)
                    && (old.version, &old.effect, &old.visibility)
                        != (cap.version, &cap.effect, &cap.visibility)
                {
                    return Err(bad("Incompatible capability version, effect or visibility"));
                }
            }
        }
        Ok(())
    }
    fn group(&self, capability: &str) -> Option<Group> {
        self.groups
            .iter()
            .copied()
            .find(|g| g.members.contains(&capability))
    }
    /// Static candidates shared by dependency reports and diagnostics. Binding,
    /// target and grant checks still take place when a caller selects a route.
    fn dependency_providers<'a>(&'a self, capability: &'a str) -> impl Iterator<Item = &'a Plugin> {
        let group = self.group(capability);
        let reserved = self.builtin_only.get(capability);
        self.plugins.values().filter(move |plugin| {
            plugin.info.status == "ready"
                && reserved.is_none_or(|&id| plugin.info.builtin && plugin.id() == id)
                && plugin.info.manifest.find(capability).is_some()
                && group.is_none_or(|g| g.incompatibility(&plugin.info.manifest).is_none())
        })
    }
    /// Keep the installed manifest intact for repair and compatibility
    /// checks, but only advertise the operations callers can actually route.
    fn advertised(&self, plugin: &Plugin) -> PluginInfo {
        let mut info = plugin.info.clone();
        info.missing_grants = self.missing_grants(plugin);
        let mut warnings = Vec::new();
        for group in &self.groups {
            if group
                .members
                .iter()
                .any(|id| info.manifest.find(id).is_some())
                && let Some(reason) = group.incompatibility(&info.manifest)
            {
                info.manifest
                    .capabilities
                    .retain(|c| !group.members.contains(&c.id.as_str()));
                warnings.push(format!("{} 能力组不可用，{reason}", group.members[0]));
            }
        }
        if !warnings.is_empty() {
            info.error = Some(warnings.join("。"));
        }
        info
    }
    pub fn snapshot(&self, node: Node, nodes: Vec<Node>) -> Snapshot {
        Snapshot {
            host_version: None,
            supports_expected_plugin: Some(true),
            service: None,
            requires_transfer: self
                .config
                .bindings
                .iter()
                .filter(|b| self.migration_required(&b.capability))
                .map(|b| b.capability.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            suites: self.suite_list(),
            node,
            nodes,
            plugins: self.plugins.values().map(|p| self.advertised(p)).collect(),
            bindings: self.config.bindings.clone(),
            groups: self
                .groups
                .iter()
                .map(|group| BindingGroup {
                    scope: group.scope,
                    members: group.members.iter().map(|id| (*id).to_owned()).collect(),
                    target_owners: self
                        .target_owners
                        .iter()
                        .filter(|((member, _), _)| *member == group.members[0])
                        .map(|((_, app), owner)| ((*app).to_owned(), Some((*owner).to_owned())))
                        .collect(),
                })
                .collect(),
        }
    }
    pub fn plugin(&self, id: &str) -> Outcome<&Plugin> {
        self.plugins
            .get(id)
            .ok_or_else(|| Fault::new("not_found", "Plugin not installed"))
    }
    /// Use one owner for the entire family, including members added since
    /// the last binding. Never fall back to a different store on upgrade.
    fn owner(&self, req: &Invoke, group: Option<Group>) -> Outcome<Option<&str>> {
        self.owner_in(&self.config, req, group)
    }
    fn owner_in<'a>(
        &'a self,
        config: &'a Settings,
        req: &Invoke,
        group: Option<Group>,
    ) -> Outcome<Option<&'a str>> {
        let scope = group.map_or(Scope::Target, |g| g.scope);
        if scope == Scope::Application && (req.app.is_empty() || req.instance != "default") {
            return Err(bad("此能力组需要指定应用并使用 default 实例"));
        }
        let mut owner = None;
        let mut best = 0;
        let mut conflict = false;
        for b in &config.bindings {
            if !group.map_or(b.capability == req.capability, |g| {
                g.members.contains(&b.capability.as_str())
            }) {
                continue;
            }
            if scope == Scope::Global && (!b.app.is_empty() || !b.instance.is_empty()) {
                return Err(Fault::new(
                    "unavailable",
                    "此能力组存在旧的局部绑定，请省略 app 和 instance 重新全局绑定",
                ));
            }
            if !b.app.is_empty() && b.app != req.app {
                continue;
            }
            if scope == Scope::Application && !b.instance.is_empty() && b.instance != "default" {
                return Err(Fault::new(
                    "unavailable",
                    "此能力组存在旧的实例绑定，请重新绑定到 default 实例",
                ));
            }
            if !b.instance.is_empty() && b.instance != req.instance {
                continue;
            }
            let score = 2 * u8::from(!b.app.is_empty()) + u8::from(!b.instance.is_empty());
            if let Some(previous) = owner
                && best == score
            {
                conflict |= previous != b.plugin.as_str();
            } else if owner.is_none() || best < score {
                owner = Some(b.plugin.as_str());
                best = score;
                conflict = false;
            }
        }
        if conflict {
            return Err(Fault::new(
                "unavailable",
                "同一能力组绑定了不同实现，请重新绑定整组能力",
            ));
        }
        Ok(owner.or_else(|| {
            let key = (*group?.members.first()?, req.app.as_str());
            self.target_owners.get(&key).copied()
        }))
    }
    pub(crate) fn has_binding(&self, req: &Invoke) -> bool {
        self.owner(req, self.group(&req.capability))
            .is_ok_and(|v| v.is_some())
    }
    pub fn select(&self, req: &Invoke) -> Outcome<&Plugin> {
        if self.direct.contains(req.capability.as_str())
            && !self.stateful.contains(req.capability.as_str())
        {
            return Err(Fault::new(
                "forbidden",
                "Only a local transfer may address this endpoint",
            ));
        }
        let group = self.group(&req.capability);
        if req.app.is_empty()
            && let Some(group) = group
            && self
                .target_owners
                .keys()
                .any(|(member, _)| *member == group.members[0])
        {
            // Disabling a protected owner must not make an unscoped call
            // eligible for a previous owner or a different application's store.
            return Err(bad(
                "Specify the application for this protected target group",
            ));
        }
        let eligible = |p: &Plugin| {
            p.info.status == "ready"
                && p.supports(req)
                && group.is_none_or(|g| g.incompatibility(&p.info.manifest).is_none())
        };
        let owner = self.owner(req, group)?;
        if owner.is_none()
            && group.is_some_and(|g| g.scope == Scope::Global)
            && self.stateful.contains(req.capability.as_str())
        {
            return Err(Fault::new(
                "unavailable",
                "Missing owner of a protected global store",
            ));
        }
        if let Some(&expected) = self.builtin_only.get(req.capability.as_str())
            && (owner != Some(expected) || !self.plugin(expected)?.info.builtin)
        {
            return Err(Fault::new(
                "unavailable",
                "The trusted built-in owner is missing or the binding differs",
            ));
        }
        if let Some(id) = owner {
            let p = self.plugin(id)?;
            if !eligible(p) {
                return Err(Fault::new(
                    "unavailable",
                    "Bound plugin is unavailable or incomplete for this target",
                ));
            }
            return Ok(p);
        }
        let mut choices = self.plugins.values().filter(|p| eligible(p));
        let found = choices.next().ok_or_else(|| {
            Fault::new(
                "unavailable",
                "No enabled plugin provides this capability and its complete group for the selected target",
            )
        })?;
        if choices.next().is_some() {
            return Err(Fault::new(
                "ambiguous",
                "Specify an application or bind one implementation explicitly",
            ));
        }
        Ok(found)
    }
    fn persist(&mut self, store: &Store, settings: Settings) -> Outcome<()> {
        store.set("registry", &settings).map_err(internal_error)?;
        self.config = settings;
        self.generation += 1;
        Ok(())
    }
    pub(crate) fn host_only(&self, id: &str) -> bool {
        self.direct.contains(id) || self.serialized.contains(id) || self.scoped.contains(id)
    }
    pub(crate) fn migration_required(&self, id: &str) -> bool {
        self.stateful.contains(id)
            || self.config.migrated.contains(id)
            || self.group(id).is_some_and(|g| {
                g.members
                    .iter()
                    .any(|other| self.config.migrated.contains(*other))
            })
    }
    pub fn missing_grants(&self, plugin: &Plugin) -> Vec<String> {
        plugin
            .info
            .manifest
            .requires
            .iter()
            .filter(|id| {
                !plugin.info.grants.contains(id)
                    && self
                        .plugins
                        .values()
                        .filter_map(|p| p.info.manifest.find(id))
                        .any(|c| c.visibility != Visibility::Public || c.effect != Effect::Read)
            })
            .cloned()
            .collect()
    }
    pub fn verify_executable(&self, p: &Plugin) -> Outcome<()> {
        if let Some(hash) = self.config.installed.get(p.id())
            && digest(&p.exe).as_ref().ok() != Some(hash)
        {
            return Err(Fault::new(
                "plugin_unavailable",
                "Installed executable is missing or changed. Reinstall the identical version.",
            ));
        }
        Ok(())
    }
    pub fn owns_group(&self, source: &str, group: &[&str]) -> bool {
        !self
            .config
            .bindings
            .iter()
            .any(|b| group.contains(&b.capability.as_str()) && b.plugin != source)
    }
}
