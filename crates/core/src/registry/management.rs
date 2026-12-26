//! Changes to the registry are persisted before they become visible to a caller.
use super::{Plugin, Registry, bad, digest};
use crate::policy::Scope;
use crate::{Store, internal_error, private_dir, process};
use agentdrome_contracts::*;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::NamedTempFile;
impl Registry {
    pub async fn install(
        &mut self,
        store: &Store,
        exe: &Path,
        allow: &[String],
    ) -> Outcome<PluginInfo> {
        let dir = store.home().join("installed");
        private_dir(&dir).map_err(internal_error)?;
        if !exe.is_file() {
            return Err(bad("Specify a trusted executable file"));
        }
        let mut copy = NamedTempFile::new_in(&dir).map_err(internal_error)?;
        std::io::copy(&mut fs::File::open(exe).map_err(internal_error)?, &mut copy)
            .map_err(internal_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            copy.as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))
                .map_err(internal_error)?;
        }
        copy.as_file().sync_all().map_err(internal_error)?;
        let hash = digest(copy.path())?;
        let path = dir.join(&hash);
        drop(copy.persist(&path).map_err(internal_error)?);
        let manifest = process::describe(&path, store.home()).await?;
        self.compatible(&manifest)?;
        if allow.iter().any(|id| !manifest.requires.contains(id)) {
            return Err(bad("Only explicitly declared dependencies can be granted"));
        }
        let id = manifest.id.clone();
        let mut settings = self.config.clone();
        if let Some(old) = self.plugins.get(&id) {
            if settings.installed.get(&id) != Some(&hash)
                || old.info.builtin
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
            settings.installed.insert(id.clone(), hash);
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
        self.persist(store, settings)?;
        let info = PluginInfo {
            manifest,
            builtin: false,
            enabled,
            grants,
            missing_grants: vec![],
            status: if enabled { "ready" } else { "disabled" }.into(),
            error: None,
        };
        let plugin = Plugin { info, exe: path };
        let advertised = self.advertised(&plugin);
        self.plugins.insert(id, plugin);
        Ok(advertised)
    }
    fn check_binding(&self, b: &Binding) -> Outcome<()> {
        if self.stateful.contains(b.capability.as_str()) {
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
    pub fn manage(&mut self, store: &Store, req: &Invoke, apply: bool) -> Outcome<Value> {
        let mut settings = self.config.clone();
        match req.capability.as_str() {
            "plugin.authorize" => {
                let id = req.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                let grants: std::collections::BTreeSet<String> =
                    serde_json::from_value(req.input["allow"].clone())
                        .map_err(|_| bad("Invalid grants"))?;
                let plugin = self.plugin(id)?;
                if plugin.info.builtin
                    || grants
                        .iter()
                        .any(|id| !plugin.info.manifest.requires.contains(id))
                {
                    return Err(bad(
                        "Only declared dependencies of external plugins can be granted",
                    ));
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
                let b: Binding = serde_json::from_value(req.input.clone())
                    .map_err(|_| bad("Expected a binding"))?;
                let b = self.scope(b)?;
                let family = self.family(&b);
                for member in &family {
                    self.check_binding(member)?;
                }
                let missing = self.missing_grants(self.plugin(&b.plugin)?);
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
                if apply {
                    settings.bindings.extend_from_slice(&family);
                    self.persist(store, settings)?;
                }
                Ok(
                    json!({"binding":b,"bindings":family,"replaced":replaced,"missing_grants":missing,"migrates_data":false}),
                )
            }
            "plugin.unbind" => {
                let binding: Binding = serde_json::from_value(req.input.clone())
                    .map_err(|_| bad("Expected an exact binding"))?;
                if self.stateful.contains(binding.capability.as_str()) {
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
                if apply {
                    settings.bindings.retain(|b| !family.contains(b));
                    self.persist(store, settings)?;
                }
                Ok(json!({"unbound":binding,"bindings":family}))
            }
            "plugin.uninstall" => {
                let id = req.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                let p = self.plugin(id)?;
                if p.info.builtin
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
                if failed && enabled {
                    return Err(bad("Plugin failed discovery"));
                }
                if apply {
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
        settings
            .bindings
            .retain(|b| !group.contains(&b.capability.as_str()));
        for id in group {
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
