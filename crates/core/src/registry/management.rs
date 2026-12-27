//! Changes to the registry are persisted before they become visible to a caller.
use super::{Plugin, Program, Registry, Settings, bad, release::Candidate};
use crate::{Store, policy::Scope};
use agentdrome_contracts::*;
use serde_json::{Value, json};
use std::path::Path;
impl Registry {
    pub(crate) fn was_transferred(&self, capability: &str) -> bool {
        self.config.migrated.contains(capability)
    }

    pub(crate) fn installed_digest(&self, id: &str) -> Option<&str> {
        self.config.installed.get(id).map(String::as_str)
    }
    pub async fn install(
        &mut self,
        store: &Store,
        exe: &Path,
        allow: &[String],
    ) -> Outcome<PluginInfo> {
        let candidate = Candidate::stage(store, exe, None).await?;
        self.install_candidate(store, candidate, allow)
    }

    pub(super) fn install_candidate(
        &mut self,
        store: &Store,
        candidate: Candidate,
        allow: &[String],
    ) -> Outcome<PluginInfo> {
        let manifest = candidate.manifest.clone();
        #[cfg(target_os = "linux")]
        self.ensure_standalone_program(&manifest.id, &candidate.hash)?;
        let hash = candidate.hash.clone();
        self.compatible(&manifest)?;
        if allow
            .iter()
            .any(|id| self.host_only(id) || !manifest.requires.contains(id))
        {
            return Err(bad("Only explicitly declared dependencies can be granted"));
        }
        let id = manifest.id.clone();
        if self.name_conflict(&id).is_some() {
            return Err(bad("Resolve the plugin name conflict before installing"));
        }
        let mut settings = self.config.clone();
        if let Some(old) = self.plugins.get(&id) {
            if settings.installed.get(&id) != Some(&hash)
                || old.is_distribution()
                || settings
                    .manifests
                    .get(&id)
                    .is_some_and(|original| original != &manifest)
            {
                return Err(bad(
                    "ID exists. Repair with the identical executable or use a different ID.",
                ));
            }
            if !allow.is_empty() {
                return Err(bad(
                    "Repair preserves grants. Use plugin authorize to edit them.",
                ));
            }
        } else {
            settings.unregistered.remove(&id);
            settings.installed.insert(id.clone(), hash.clone());
            settings
                .grants
                .insert(id.clone(), allow.iter().cloned().collect());
            // Installing must not change the selected implementation.
            settings.disabled.insert(id.clone());
        }
        settings.manifests.insert(id.clone(), manifest.clone());
        let enabled = !settings.disabled.contains(&id);
        let grants = settings
            .grants
            .get(&id)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let path = candidate.publish(store)?;
        self.persist(store, settings)?;
        let info = PluginInfo {
            manifest,
            builtin: false,
            source: Some(PluginSource::Installed),
            execution: Some(ExecutionKind::ProcessV1),
            enabled,
            grants,
            missing_grants: vec![],
            status: if enabled { "ready" } else { "disabled" }.into(),
            error: None,
        };
        let plugin = Plugin::installed(info, path, hash);
        let advertised = self.advertised(&plugin);
        self.plugins.insert(id, plugin);
        Ok(advertised)
    }
    // Before the first protected binding, an ambiguous legacy catalog
    // needs an explicit owner. Once initialized it can never re-enter bootstrap.
    // A pre-global per-application binding is unreadable until repaired.
    // Scope normalization may keep the sole owner, never change it, and
    // must not silently reconcile multiple existing stores.
    fn repair_global_scope(&self, b: &Binding) -> bool {
        let Some(group) = self
            .group(&b.capability)
            .filter(|g| g.scope == Scope::Global)
        else {
            return false;
        };
        if !self.stateful.contains(b.capability.as_str())
            || !self.owns_group(&b.plugin, group.members)
        {
            return false;
        }
        let mut rows = self
            .config
            .bindings
            .iter()
            .filter(|row| group.members.contains(&row.capability.as_str()))
            .peekable();
        if rows.peek().is_none() {
            return !self.config.initialized.contains(group.members[0])
                && !group
                    .members
                    .iter()
                    .any(|id| self.config.migrated.contains(*id));
        }
        rows.any(|row| !row.app.is_empty() || !row.instance.is_empty())
    }
    fn check_binding(&self, b: &Binding) -> Outcome<()> {
        if self.direct.contains(b.capability.as_str())
            || (self.migration_required(&b.capability) && !self.repair_global_scope(b))
        {
            return Err(bad(
                "Use plugin replace to migrate the whole capability family",
            ));
        }
        if !b.app.is_empty() && !valid_id(&b.app)
            || !b.instance.is_empty() && !valid_id(&b.instance)
        {
            return Err(bad("Invalid binding target"));
        }
        let p = self.plugin(&b.plugin)?;
        let m = &p.info.manifest;
        if p.info.status != "ready"
            || m.find(&b.capability).is_none()
            || !b.app.is_empty() && !m.apps.is_empty() && !m.apps.contains(&b.app)
            || !b.instance.is_empty()
                && !m.instances.is_empty()
                && !m.instances.contains(&b.instance)
        {
            return Err(bad(
                "Plugin is not enabled or does not support this binding",
            ));
        }
        Ok(())
    }
    fn family(&self, binding: &Binding) -> Vec<Binding> {
        let Some(group) = self.group(&binding.capability) else {
            return vec![binding.clone()];
        };
        group
            .members
            .iter()
            .map(|id| Binding {
                capability: (*id).into(),
                ..binding.clone()
            })
            .collect()
    }
    fn scope(&self, mut binding: Binding) -> Outcome<Binding> {
        let p = self.plugin(&binding.plugin)?;
        let m = &p.info.manifest;
        if let Some(group) = self.group(&binding.capability) {
            if let Some(reason) = group.incompatibility(m) {
                return Err(bad(format!("无法绑定整组能力，{reason}")));
            }
            match group.scope {
                Scope::Global if !binding.app.is_empty() || !binding.instance.is_empty() => {
                    return Err(bad("此能力组必须全局绑定，请省略 app 和 instance"));
                }
                Scope::Application => {
                    if binding.app.is_empty() && m.apps.len() != 1 {
                        return Err(bad("按应用绑定需要指定应用"));
                    }
                    if !binding.instance.is_empty() && binding.instance != "default" {
                        return Err(bad("此能力组只允许绑定 default 实例"));
                    }
                    binding.instance = "default".into();
                }
                _ => {}
            }
        }
        if binding.app.is_empty() && m.apps.len() == 1 {
            binding.app.clone_from(&m.apps[0]);
        }
        if binding.instance.is_empty() && m.instances.len() == 1 {
            binding.instance.clone_from(&m.instances[0]);
        }
        Ok(binding)
    }
    /// Compare all scopes affected by a binding edit, including a wildcard.
    /// A disabled owner or an incomplete adapter must never silently select
    /// a different on-disk profile on a subsequent launch.
    fn preserve_targets(&self, next: &Settings, binding: &Binding) -> Outcome<()> {
        let Some(group) = self.group(&binding.capability) else {
            return Ok(());
        };
        if group.scope != Scope::Target {
            return Ok(());
        }
        for &(member, app) in self.target_owners.keys() {
            if member != group.members[0] || !binding.app.is_empty() && binding.app != app {
                continue;
            }
            // An exact default binding can mask a different wildcard owner.
            // The empty instance matches only wildcards, so it represents
            // every other instance without an explicit rule, including future ones.
            let mut targets = std::collections::BTreeSet::from(["", "default"]);
            for b in self.config.bindings.iter().chain(&next.bindings) {
                if group.members.contains(&b.capability.as_str()) && !b.instance.is_empty() {
                    targets.insert(&b.instance);
                }
            }
            for instance in targets {
                let mut req = Invoke::new(member, Value::Null).app(app);
                req.instance = instance.to_owned();
                let current = self.owner(&req, Some(group))?;
                let after = self.owner_in(next, &req, Some(group))?;
                if current != after {
                    return Err(bad(
                        "This target owns managed profiles. A binding alone cannot migrate them.",
                    ));
                }
            }
        }
        Ok(())
    }
    /// Calculate the exact next configuration once. The preview, ordinary
    /// bind and checker-backed draft all use this same typed change.
    fn binding_plan(&self, b: Binding) -> Outcome<(Settings, Binding, Value)> {
        let mut settings = self.config.clone();
        let b = self.scope(b)?;
        let family = self.family(&b);
        for member in &family {
            self.check_binding(member)?;
        }
        let chosen = self.plugin(&b.plugin)?;
        // A native executable has one file identity. Linked capabilities
        // can fail independently, including siblings in a binding group.
        match chosen.program {
            Program::ProcessV1 { .. } => self.verify_executable(chosen)?,
            #[cfg(target_os = "linux")]
            Program::Cordis(_) => self.verify_executable(chosen)?,
            Program::Builtin(_) => {
                for member in &family {
                    self.verify_service(chosen, &member.capability)?;
                }
            }
        }
        let missing = self.missing_grants(chosen);
        let scope = self.group(&b.capability).map_or(Scope::Target, |g| g.scope);
        // Older versions allowed per-target bindings for catalogs.
        // Show all rows removed by the new scope before committing.
        let mut replaced = Vec::new();
        settings.bindings.retain(|old| {
            let overlaps = match scope {
                Scope::Global => true,
                Scope::Application => old.app == b.app,
                Scope::Target => old.app == b.app && old.instance == b.instance,
            };
            if overlaps
                && family
                    .iter()
                    .any(|member| old.capability == member.capability)
            {
                if !family.contains(old) {
                    replaced.push(old.clone());
                }
                false
            } else {
                true
            }
        });
        if scope == Scope::Global && self.stateful.contains(b.capability.as_str()) {
            settings.initialized.insert(family[0].capability.clone());
        }
        settings.bindings.extend_from_slice(&family);
        self.preserve_targets(&settings, &b)?;
        let summary = json!({"binding":b,"bindings":family,"replaced":replaced,"missing_grants":missing,"migrates_data":false});
        Ok((settings, b, summary))
    }

    /// The caller always uses a cloned registry. A disabled, single-target
    /// reader can be activated and bound atomically without an ambiguous gap.
    pub(crate) fn propose_binding(&mut self, req: &Invoke) -> Outcome<(Binding, Value)> {
        let b: Binding =
            serde_json::from_value(req.input.clone()).map_err(|_| bad("Expected a binding"))?;
        let plugin = self
            .plugins
            .get_mut(&b.plugin)
            .ok_or_else(|| bad("Plugin not installed"))?;
        let activate = plugin.info.status == "disabled";
        if activate {
            let m = &plugin.info.manifest;
            if m.capabilities.len() != 1
                || m.apps.len() != 1
                || m.capabilities[0].effect != Effect::Read
            {
                return Err(bad("Enable the multi-capability plugin separately"));
            }
            plugin.info.status = "ready".into();
            plugin.info.enabled = true;
            self.config.disabled.remove(&b.plugin);
        }
        let (settings, b, mut summary) = self.binding_plan(b)?;
        self.config = settings;
        summary["enable_on_apply"] = json!(activate);
        Ok((b, summary))
    }
    pub(crate) fn publish_binding(&mut self, store: &Store, mut draft: Self) -> Outcome<()> {
        if draft.generation != self.generation || !self.revocations.same_channel(&draft.revocations)
        {
            return Err(Fault::new("conflict", "Registry changed. Preview again."));
        }
        draft.generation = self.publish_config(store, &draft.config)?;
        draft.reset_reenabled(&self.config);
        *self = draft;
        Ok(())
    }

    fn unbind_plan(&self, req: &Invoke) -> Outcome<(Settings, Value)> {
        let mut settings = self.config.clone();
        let binding: Binding = serde_json::from_value(req.input.clone())
            .map_err(|_| bad("Expected an exact binding"))?;
        // A legacy external registration cannot serve a newly
        // reserved capability. Permit its explicit removal.
        let legacy = self
            .builtin_only
            .get(binding.capability.as_str())
            .is_some_and(|&owner| owner != binding.plugin || self.name_conflict(owner).is_some());
        if self.migration_required(&binding.capability) && !legacy {
            return Err(bad("Use plugin replace for this capability family"));
        }
        let binding = if settings.bindings.contains(&binding) {
            binding
        } else {
            self.scope(binding)?
        };
        if !settings.bindings.contains(&binding) {
            return Err(bad("Binding does not exist or has changed"));
        }
        let mut family = self.family(&binding);
        family.retain(|b| settings.bindings.contains(b));
        settings.bindings.retain(|b| !family.contains(b));
        self.preserve_targets(&settings, &binding)?;
        Ok((settings, json!({"unbound":binding,"bindings":family})))
    }

    /// Only construct the candidate. Admission, durable publication and the
    /// second check of its file identity belong to the caller.
    pub(super) fn route_candidate(&self, req: &Invoke, checker: bool) -> Outcome<Self> {
        let mut draft = self.clone();
        if req.capability == "plugin.unbind" {
            draft.config = self.unbind_plan(req)?.0;
        } else if checker {
            draft.propose_binding(req)?;
        } else {
            let binding =
                serde_json::from_value(req.input.clone()).map_err(|_| bad("Expected a binding"))?;
            draft.config = self.binding_plan(binding)?.0;
        }
        Ok(draft)
    }

    pub fn manage(&mut self, store: &Store, req: &Invoke, apply: bool) -> Outcome<Value> {
        let mut settings = self.config.clone();
        match req.capability.as_str() {
            "plugin.suite" => self.change_suite(store, &req.input, apply),
            "plugin.authorize" => {
                let id = req.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                let grants: std::collections::BTreeSet<String> =
                    serde_json::from_value(req.input["allow"].clone())
                        .map_err(|_| bad("Invalid grants"))?;
                let plugin = self.plugin(id)?;
                if self.name_conflict(id).is_some()
                    || plugin.is_distribution()
                    || grants
                        .iter()
                        .any(|id| self.host_only(id) || !plugin.info.manifest.requires.contains(id))
                {
                    return Err(bad(
                        "Only declared dependencies of external plugins can be granted",
                    ));
                }
                // A withdrawal must remain available when the file is lost.
                if grants.iter().any(|g| !plugin.info.grants.contains(g)) {
                    self.verify_executable(plugin)?;
                }
                let report = json!({"id":id,"previous":plugin.info.grants,"next":grants});
                if apply {
                    settings.grants.insert(id.into(), grants.clone());
                    self.persist(store, settings)?;
                    self.plugins.get_mut(id).expect("plugin exists").info.grants =
                        grants.into_iter().collect();
                }
                Ok(report)
            }
            "plugin.bind" => {
                let b = serde_json::from_value(req.input.clone())
                    .map_err(|_| bad("Expected a binding"))?;
                let (next, _, summary) = self.binding_plan(b)?;
                if apply {
                    self.persist(store, next)?;
                }
                Ok(summary)
            }
            "plugin.unbind" => {
                let (next, summary) = self.unbind_plan(req)?;
                if apply {
                    self.persist(store, next)?;
                }
                Ok(summary)
            }
            "plugin.uninstall" => {
                let id = req.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                #[cfg(target_os = "linux")]
                self.ensure_standalone_plugin(id)?;
                let p = self.plugin(id)?;
                if p.is_distribution()
                    || p.info.enabled
                    || settings.bindings.iter().any(|b| b.plugin == id)
                {
                    return Err(bad(
                        "Only disabled, unbound external plugins can be uninstalled",
                    ));
                }
                // Unregister only. A running invocation pins its executable
                // and private data may be required to roll back a migration.
                if apply {
                    settings.disabled.remove(id);
                    settings.installed.remove(id);
                    settings.unregistered.insert(id.to_owned());
                    settings.previous.remove(id);
                    settings.manifests.remove(id);
                    settings.grants.remove(id);
                    self.persist(store, settings)?;
                    self.plugins.remove(id);
                }
                Ok(serde_json::json!({"id":id,"uninstalled":true,"data_retained":true}))
            }
            "plugin.disable" | "plugin.enable" => {
                let id = req.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                let p = self.plugin(id)?;
                let failed = p.info.status == "failed";
                let enabled = req.capability == "plugin.enable";
                if enabled {
                    if failed {
                        return Err(bad("Plugin failed discovery"));
                    }
                    self.verify_executable(p)?;
                }
                if apply {
                    settings.suites.release(id);
                    if enabled {
                        settings.disabled.remove(id);
                    } else {
                        settings.disabled.insert(id.into());
                    }
                    self.persist(store, settings)?;
                    let p = self
                        .plugins
                        .get_mut(id)
                        .expect("plugin must exist under exclusive access");
                    p.info.enabled = enabled;
                    if !failed {
                        p.info.status = if enabled { "ready" } else { "disabled" }.into();
                    }
                }
                Ok(serde_json::json!({"id":id,"enabled":enabled}))
            }
            _ => Err(bad("Unsupported plugin management action")),
        }
    }
}
impl Registry {
    // An application-scoped store can be moved as a whole only when one
    // implementation owns every application, including newly discovered ones.
    // Split histories must never be silently combined.
    pub(crate) fn validate_transfer_route(
        &self,
        src: &Plugin,
        dst: &Plugin,
        id: &str,
    ) -> Outcome<()> {
        if let Some(group) = self.group(id) {
            if group.incompatibility(&src.info.manifest).is_some()
                || group.incompatibility(&dst.info.manifest).is_some()
            {
                return Err(bad(
                    "Both endpoints must support the complete capability group",
                ));
            }
            if group.scope == Scope::Application {
                if !src.info.manifest.apps.is_empty()
                    || !dst.info.manifest.apps.is_empty()
                    || self.plugins.values().any(|p| {
                        p.id() != src.id()
                            && p.info.status == "ready"
                            && group.incompatibility(&p.info.manifest).is_none()
                    })
                {
                    return Err(bad(
                        "Application-scoped data requires a unique source for all applications",
                    ));
                }
                return Ok(());
            }
        }
        if self.select(&Invoke::new(id, json!({})))?.id() != src.id() {
            return Err(bad("Source must own every capability in the group"));
        }
        Ok(())
    }

    pub(crate) fn cutover(
        &mut self,
        store: &Store,
        from: &str,
        to: &str,
        group: &[&str],
    ) -> Outcome<()> {
        let mut settings = self.config.clone();
        settings.disabled.insert(from.into());
        settings.disabled.remove(to);
        for id in group {
            settings.migrated.insert((*id).to_owned());
            if self
                .group(id)
                .is_some_and(|g| g.scope == Scope::Application)
            {
                // Keep explicit application routes visible. Pin the fallback
                // as well, so even an app discovered after a restart cannot
                // silently use an old journal if the new owner is disabled.
                for binding in settings.bindings.iter_mut().filter(|b| b.capability == *id) {
                    binding.plugin = to.to_owned();
                }
                if settings
                    .bindings
                    .iter()
                    .any(|b| b.capability == *id && b.app.is_empty())
                {
                    continue;
                }
            } else {
                settings.bindings.retain(|b| b.capability != *id);
            }
            settings.bindings.push(Binding {
                capability: (*id).into(),
                plugin: to.into(),
                app: String::new(),
                instance: String::new(),
            })
        }
        self.persist(store, settings)?;
        for (id, enabled) in [(from, false), (to, true)] {
            let plugin = self.plugins.get_mut(id).expect("checked transfer endpoint");
            plugin.info.enabled = enabled;
            plugin.info.status = if enabled { "ready" } else { "disabled" }.into();
        }
        Ok(())
    }
}
