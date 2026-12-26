mod management;
#[cfg(test)]
mod tests;
use crate::policy::{Group, Scope};
use crate::{Grants, internal_error, process, storage::Store};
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
    disabled: BTreeSet<String>,
    installed: BTreeMap<String, String>,
    bindings: Vec<Binding>,
    #[serde(default)]
    grants: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    manifests: BTreeMap<String, Manifest>,
}
#[derive(Clone)]
pub struct Plugin {
    pub info: PluginInfo,
    pub exe: PathBuf,
}
impl Plugin {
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

#[derive(Clone)]
pub struct Registry {
    pub(crate) plugins: BTreeMap<String, Plugin>,
    config: Settings,
    stateful: BTreeSet<&'static str>,
    groups: Vec<Group>,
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
        for &(capability, plugin) in &policy.owners {
            if !stateful.insert(capability) {
                return Err(bad("Stateful capability declared twice"));
            }
            if !config
                .bindings
                .iter()
                .any(|b| b.capability == capability && b.app.is_empty() && b.instance.is_empty())
            {
                config.bindings.push(Binding {
                    capability: capability.into(),
                    plugin: plugin.into(),
                    app: String::new(),
                    instance: String::new(),
                });
            }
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
        let mut registry = Self {
            plugins: BTreeMap::new(),
            config,
            stateful,
            groups: policy.groups.clone(),
            generation: 0,
        };
        let mut candidates = bundled
            .into_iter()
            .map(|(id, path)| (id, path, None))
            .collect::<Vec<_>>();
        for (id, hash) in &registry.config.installed {
            if !valid_id(id) || !valid_id(hash) {
                return Err(bad("Invalid registry entry"));
            }
            candidates.push((
                id.clone(),
                store.home().join("installed").join(hash),
                Some(hash.clone()),
            ));
        }
        for (id, path, hash) in candidates {
            if !valid_id(&id) || registry.plugins.contains_key(&id) {
                return Err(bad("Invalid or duplicate plugin identifier"));
            }
            let discovered = async {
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
                    process::describe(&path, store.home()).await?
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
        Ok(registry)
    }
    fn compatible(&self, m: &Manifest) -> Outcome<()> {
        verify(m)?;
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
        let scope = group.map_or(Scope::Target, |g| g.scope);
        if scope == Scope::Application && (req.app.is_empty() || req.instance != "default") {
            return Err(bad("此能力组需要指定应用并使用 default 实例"));
        }
        let mut owner = None;
        let mut best = 0;
        let mut conflict = false;
        for b in &self.config.bindings {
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
        Ok(owner)
    }
    pub fn select(&self, req: &Invoke) -> Outcome<&Plugin> {
        let group = self.group(&req.capability);
        let eligible = |p: &Plugin| {
            p.info.status == "ready"
                && p.supports(req)
                && group.is_none_or(|g| g.incompatibility(&p.info.manifest).is_none())
        };
        if let Some(id) = self.owner(req, group)? {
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
