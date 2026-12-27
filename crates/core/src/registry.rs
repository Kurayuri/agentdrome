mod catalog;
mod defaults;
mod diagnostics;
mod discovery;
mod impact;
mod management;
#[cfg(target_os = "linux")]
pub(crate) mod packages;
mod program;
mod release;
mod resolve;
#[cfg(target_os = "linux")]
pub(crate) use resolve::Target;
mod revocation;
mod state;
mod suite;
mod switching;
mod target;
mod web;
pub use catalog::{CatalogEntry, check_manifest};
pub use program::Bundled;
pub(crate) use program::Verified;
use program::{Program, digest};
pub(crate) use revocation::Lease;
pub(crate) use state::State;
pub use suite::{Member, Suite};
pub use web::{WebCandidate, WebChange};
#[cfg(test)]
pub(crate) mod tests;
use crate::policy::{Group, Scope};
use crate::{Grants, internal_error, storage::Store};
use agentdrome_contracts::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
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
    /// A future distribution can add a previously unregistered external ID.
    /// Retain provenance across uninstall until its data is explicitly archived.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unregistered: BTreeSet<String>,
    #[serde(default)]
    suites: suite::State,
    #[serde(default)]
    previous: BTreeMap<String, release::Version>,
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    packages: BTreeMap<String, packages::Record>,
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    package_retained: BTreeMap<String, String>,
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
    #[cfg(target_os = "linux")]
    let packaged = state.package_members()?;
    for (id, hash) in &state.installed {
        ensure!(valid_id(id), "invalid registered plugin ID");
        if let Some(m) = state.manifests.get(id) {
            ensure!(&m.id == id, "inconsistent saved plugin");
            verify(m)?;
        }
        #[cfg(target_os = "linux")]
        if packaged.contains(id) {
            // The recovery reader checks the full directory separately.
            continue;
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

// Early v1 hosts did not remember unregistered IDs. The three stateless
// predecessors could leave an empty working directory, never private data.
// Do not apply that inference to a distribution program that owns state.
fn unexpected_builtin_data(store: &Store, id: &str) -> bool {
    let root = store.home().join("data");
    let dir = root.join(id);
    for path in [&root, &dir] {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Ok(m) if m.is_dir() => {}
            _ => return true,
        }
    }
    !fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

impl Settings {
    fn reserve_names(&mut self, store: &Store, bundled: &[Bundled]) -> Outcome<bool> {
        let mut names = BTreeSet::new();
        let mut changed = false;
        #[cfg(target_os = "linux")]
        {
            changed |= self.prune_retained(store)?;
        }
        for bundle in bundled {
            let id = &bundle.manifest.id;
            if !valid_id(id) || !names.insert(id) {
                return Err(bad("Invalid or duplicate bundled plugin identifier"));
            }
            #[cfg(target_os = "linux")]
            if self.package_reserved(id) {
                changed |= self.name_conflicts.insert(id.clone());
                continue;
            }
            if self.installed.contains_key(id)
                || (matches!(bundle.program, Program::Builtin(_))
                    && unexpected_builtin_data(store, id))
            {
                changed |= self.name_conflicts.insert(id.clone());
            } else if self.name_conflicts.contains(id) || self.unregistered.contains(id) {
                // Only a confirmed absence is safe. An unreadable directory or
                // dangling symlink still belongs to the previous installation.
                let path = store.home().join("data").join(id);
                if fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    changed |= self.name_conflicts.remove(id);
                    changed |= self.unregistered.remove(id);
                } else {
                    changed |= self.name_conflicts.insert(id.clone());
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
        // Preserve existing rows for recovery by the previous host. Never
        // create a new protected binding to either side of a name collision.
        if self.name_conflicts.contains(owner) {
            return Ok(false);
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
    pub(crate) source: PluginSource,
    program: Program,
}
impl Plugin {
    pub(crate) fn is_distribution(&self) -> bool {
        self.source == PluginSource::Distribution
    }

    fn installed(info: PluginInfo, exe: std::path::PathBuf, sha256: String) -> Self {
        Self {
            info,
            source: PluginSource::Installed,
            program: Program::ProcessV1 { exe, sha256 },
        }
    }

    #[cfg(test)]
    fn fixture(manifest: Manifest, source: PluginSource) -> Self {
        Self {
            source,
            info: PluginInfo {
                package_id: None,
                manifest,
                builtin: source == PluginSource::Distribution,
                source: Some(source),
                execution: Some(ExecutionKind::ProcessV1),
                enabled: true,
                status: "ready".into(),
                error: None,
                grants: vec![],
                missing_grants: vec![],
            },
            program: Program::ProcessV1 {
                exe: Default::default(),
                sha256: String::new(),
            },
        }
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
}

#[derive(Clone, Default)]
pub struct Registry {
    pub(crate) plugins: BTreeMap<String, Plugin>,
    config: Settings,
    revocations: revocation::Revocations,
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
    let mut declared = None;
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
        if !cap.inject.is_empty() {
            // Index a wide requires list once, only for manifests using inject.
            let allowed =
                declared.get_or_insert_with(|| m.requires.iter().collect::<BTreeSet<_>>());
            let mut seen = BTreeSet::new();
            if cap.inject.len() > allowed.len()
                || cap
                    .inject
                    .iter()
                    .any(|id| !allowed.contains(id) || !seen.insert(id))
            {
                return Err(bad(
                    "Injected services must be unique and declared in requires",
                ));
            }
        }
        for schema in [&cap.input_schema, &cap.output_schema] {
            if !schema.is_object() || jsonschema::validator_for(schema).is_err() {
                return Err(bad("Invalid capability JSON schema"));
            }
        }
    }
    Ok(())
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

    pub async fn load(store: &Store, bundled: Vec<Bundled>, policy: &Grants) -> Outcome<Self> {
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
            revocations: Default::default(),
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
        seeded |= registry.discover(store, bundled, policy).await?;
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
                && reserved.is_none_or(|&id| plugin.is_distribution() && plugin.id() == id)
                && plugin.info.manifest.find(capability).is_some()
                && group.is_none_or(|g| g.incompatibility(&plugin.info.manifest).is_none())
        })
    }
    /// Keep the installed manifest intact for repair and compatibility
    /// checks, but only advertise the operations callers can actually route.
    fn advertised(&self, plugin: &Plugin) -> PluginInfo {
        let mut info = plugin.info.clone();
        #[cfg(target_os = "linux")]
        {
            info.package_id = self.package_owner(plugin.id()).map(str::to_owned);
        }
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
            registry_generation: Some(self.generation),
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
    /// Check revocations since this routing snapshot. The caller still has to
    /// establish that the plugin and its requested operation are authorized.
    pub(crate) fn lease(&self, plugin_id: &str) -> Lease {
        Lease::new(self, plugin_id)
    }
    fn publish_config(&self, store: &Store, next: &Settings) -> Outcome<u64> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| bad("Registry generation exhausted"))?;
        store.set("registry", next).map_err(internal_error)?;
        self.record_revocations(next, generation);
        Ok(generation)
    }
    fn persist(&mut self, store: &Store, settings: Settings) -> Outcome<()> {
        self.generation = self.publish_config(store, &settings)?;
        let previous = std::mem::replace(&mut self.config, settings);
        self.reset_reenabled(&previous);
        Ok(())
    }

    // A preview, failed persistence or unrelated registry change must never
    // clear a capability fault. Only the new generation gets fresh state.
    fn reset_reenabled(&mut self, previous: &Settings) {
        for id in previous.disabled.difference(&self.config.disabled) {
            if let Some(plugin) = self.plugins.get_mut(id)
                && let Program::Builtin(code) = &mut plugin.program
            {
                *code = code.reenabled();
            }
        }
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
    pub(crate) fn verified(&self, p: &Plugin) -> Outcome<Verified> {
        if self.name_conflict(p.id()).is_some()
            || match (p.source, &p.program) {
                (PluginSource::Distribution, _) => self.config.installed.contains_key(p.id()),
                (PluginSource::Installed, Program::ProcessV1 { sha256, .. }) => {
                    self.installed_digest(p.id()) != Some(sha256)
                }
                #[cfg(target_os = "linux")]
                (PluginSource::Installed, Program::Cordis(script)) => {
                    p.id() != script.id || self.installed_digest(p.id()) != Some(&script.sha256)
                }
                (PluginSource::Installed, Program::Builtin(_)) => true,
            }
        {
            return Err(Fault::new(
                "plugin_unavailable",
                "Plugin source is inconsistent",
            ));
        }
        p.program.verify(p.source)
    }

    pub fn verify_executable(&self, p: &Plugin) -> Outcome<()> {
        self.verified(p).map(drop)
    }

    pub(crate) fn verify_service(&self, plugin: &Plugin, capability: &str) -> Outcome<()> {
        plugin.capability(capability)?;
        self.verified(plugin)?.check(capability)
    }

    pub fn owns_group(&self, source: &str, group: &[&str]) -> bool {
        !self
            .config
            .bindings
            .iter()
            .any(|b| group.contains(&b.capability.as_str()) && b.plugin != source)
    }
}
