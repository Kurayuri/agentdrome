//! A suite references installed trusted implementations. It cannot install
//! executables, grant permissions, select an alternative or migrate a store.
use super::{Registry, Settings, bad};
use crate::Store;
use agentdrome_contracts::{Invoke, Outcome, PROTOCOL, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Suite {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub members: &'static [Member],
    pub views: &'static [&'static str],
}

#[derive(Clone, Copy)]
pub struct Member {
    pub plugin: &'static str,
    pub capability: &'static str,
    pub app: &'static str,
    pub optional: bool,
}

impl Member {
    pub const fn required(
        plugin: &'static str,
        capability: &'static str,
        app: &'static str,
    ) -> Self {
        Self {
            plugin,
            capability,
            app,
            optional: false,
        }
    }
    pub const fn optional(
        plugin: &'static str,
        capability: &'static str,
        app: &'static str,
    ) -> Self {
        Self {
            plugin,
            capability,
            app,
            optional: true,
        }
    }
    fn request(&self) -> Invoke {
        Invoke::new(self.capability, Value::Null).app(self.app)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct State {
    installed: BTreeMap<String, Installation>,
    managed: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Installation {
    version: String,
    modules: BTreeSet<String>,
    options: BTreeSet<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Install,
    Upgrade,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: String,
    action: Action,
    #[serde(default)]
    include: BTreeSet<String>,
}

impl State {
    /// Explicit manual choices stop a suite from owning a module's lifetime.
    pub(super) fn release(&mut self, id: &str) {
        self.managed.remove(id);
    }
    fn users(&self, id: &str) -> Vec<&str> {
        self.installed
            .iter()
            .filter(|(_, s)| s.modules.contains(id))
            .map(|(name, _)| name.as_str())
            .collect()
    }
}

pub(super) fn validate(suites: &[Suite]) -> Outcome<()> {
    let mut ids = BTreeSet::new();
    for spec in suites {
        let mut members = BTreeSet::new();
        if !valid_id(spec.id)
            || !ids.insert(spec.id)
            || spec.name.is_empty()
            || spec.version.is_empty()
            || spec.members.is_empty()
            || spec.members.iter().any(|m| {
                !valid_id(m.plugin)
                    || !valid_id(m.capability)
                    || (!m.app.is_empty() && !valid_id(m.app))
                    || !members.insert((m.plugin, m.capability, m.app))
            })
        {
            return Err(bad("Invalid distribution suite"));
        }
    }
    Ok(())
}

impl Registry {
    fn suite_info(&self, spec: &Suite) -> Value {
        let installation = self.config.suites.installed.get(spec.id);
        let members:Vec<_>=spec.members.iter().map(|member|{
            let request=member.request();
            let current=self.select(&request).ok();
            let recommended=self.plugins.get(member.plugin);
            let info=recommended.map(|p|self.advertised(p));
            let mut item=json!({"recommended":member.plugin,"capability":member.capability,"app":member.app,
                "version":1,"optional":member.optional,"selected":current.map(|p|p.id()),
                "explicit":self.has_binding(&request),
                "status":info.as_ref().map_or("missing",|p|p.status.as_str()),
                "included":installation.is_some_and(|s|!member.optional || s.options.contains(member.plugin)),
                "shared_by":self.config.suites.users(member.plugin)});
            if let Some(info)=info{
                item["plugin_version"]=json!(info.manifest.version);
                item["dependencies"]=json!(info.manifest.requires);
                item["grants"]=json!(info.grants);
                item["missing_grants"]=json!(info.missing_grants);
                item["compatible"]=json!(info.manifest.find(member.capability).is_some_and(|c|c.version==1));
            }
            item
        }).collect();
        json!({"id":spec.id,"name":spec.name,"version":spec.version,"protocol":PROTOCOL,"views":spec.views,
            "installed_version":installation.map(|s|&s.version),"members":members})
    }

    pub(super) fn suite_list(&self) -> Vec<Value> {
        self.suites.iter().map(|s| self.suite_info(s)).collect()
    }

    pub(super) fn change_suite(
        &mut self,
        store: &Store,
        input: &Value,
        apply: bool,
    ) -> Outcome<Value> {
        let request: Change =
            serde_json::from_value(input.clone()).map_err(|_| bad("Expected a suite change"))?;
        let spec = self
            .suites
            .iter()
            .find(|s| s.id == request.id)
            .ok_or_else(|| bad("Unknown suite"))?;
        let mut draft = self.clone();
        let mut changes = Changes::default();
        draft.plan_suite(spec, &request, &mut changes)?;
        let report = json!({"suite":spec.id,"version":spec.version,"action":input["action"],
            "before":self.suite_info(spec),"after":draft.suite_info(spec),
            "enable":changes.enable,"disable":changes.disable,"retained":changes.retained,
            "problems":changes.problems,"ready":changes.problems.is_empty(),
            "changes_grants":false,"changes_bindings":false,"deletes_data":false});
        if apply {
            if !changes.problems.is_empty() {
                return Err(bad("Resolve the suite diagnostics before applying"));
            }
            self.publish_binding(store, draft)?;
        }
        Ok(report)
    }

    fn plan_suite(&mut self, spec: &Suite, change: &Change, changes: &mut Changes) -> Outcome<()> {
        let prior = self.config.suites.installed.get(spec.id);
        if change.action != Action::Install && prior.is_none() {
            return Err(bad("Suite is not installed"));
        }
        if change.action == Action::Remove && !change.include.is_empty()
            || change
                .include
                .iter()
                .any(|id| !spec.members.iter().any(|m| m.optional && m.plugin == id))
        {
            return Err(bad("Select only optional members of this suite"));
        }
        let mut old = prior.map(|s| s.modules.clone()).unwrap_or_default();
        if change.action == Action::Remove {
            self.config.suites.installed.remove(spec.id);
        } else {
            let mut options = prior.map(|s| s.options.clone()).unwrap_or_default();
            options.extend(change.include.iter().cloned());
            let mut modules = BTreeSet::new();
            for m in spec
                .members
                .iter()
                .filter(|m| !m.optional || options.contains(m.plugin))
            {
                let target = m.request();
                match self.select(&target) {
                    Ok(active) if !m.optional || active.id() == m.plugin => {
                        // Keep the actual implementation, including custom choices.
                        modules.insert(active.id().to_owned());
                        continue;
                    }
                    Ok(_) => {
                        changes.problem(m, "requires_explicit_binding");
                        continue;
                    }
                    Err(e) if e.code == "ambiguous" => {
                        changes.problem(m, "ambiguous");
                        continue;
                    }
                    _ => {}
                }
                if self
                    .owner(&target, self.group(m.capability))?
                    .is_some_and(|owner| owner != m.plugin)
                {
                    changes.problem(m, "bound_plugin_unavailable");
                    continue;
                }
                let Some(plugin) = self.plugins.get(m.plugin) else {
                    changes.problem(m, "install_trusted_plugin");
                    continue;
                };
                if !plugin.is_distribution()
                    || plugin.info.status != "disabled"
                    || !plugin.supports(&target)
                    || self.verify_executable(plugin).is_err()
                {
                    changes.problem(m, "review_plugin");
                    continue;
                }
                if change.action == Action::Upgrade && old.contains(m.plugin) {
                    changes.problem(m, "disabled_by_user");
                    continue;
                }
                self.set_suite_module(m.plugin, true)?;
                if self.select(&target).is_err() {
                    changes.problem(m, "incompatible");
                }
                modules.insert(m.plugin.to_owned());
                changes.enable.insert(m.plugin.to_owned());
            }
            old.retain(|id| !modules.contains(id));
            self.config.suites.installed.insert(
                spec.id.into(),
                Installation {
                    version: spec.version.into(),
                    modules,
                    options,
                },
            );
        }
        for id in old {
            let keep = !self.config.suites.managed.contains(&id)
                || !self.config.suites.users(&id).is_empty()
                || self.config.bindings.iter().any(|b| b.plugin == id);
            if keep {
                changes.retained.insert(id);
            } else {
                self.set_suite_module(&id, false)?;
                changes.disable.insert(id);
            }
        }
        Ok(())
    }

    fn set_suite_module(&mut self, id: &str, enabled: bool) -> Outcome<()> {
        let plugin = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| bad("Missing suite plugin"))?;
        if !plugin.is_distribution() {
            return Err(bad("External modules must be managed individually"));
        }
        let Settings {
            disabled, suites, ..
        } = &mut self.config;
        if enabled {
            disabled.remove(id);
            suites.managed.insert(id.into());
        } else {
            disabled.insert(id.into());
            suites.release(id);
        }
        plugin.info.enabled = enabled;
        if plugin.info.status != "failed" {
            plugin.info.status = if enabled { "ready" } else { "disabled" }.into();
        }
        Ok(())
    }
}

#[derive(Default)]
struct Changes {
    enable: BTreeSet<String>,
    disable: BTreeSet<String>,
    retained: BTreeSet<String>,
    problems: Vec<Value>,
}
impl Changes {
    fn problem(&mut self, m: &Member, code: &str) {
        self.problems
            .push(json!({"plugin":m.plugin,"capability":m.capability,"app":m.app,"code":code}));
    }
}
