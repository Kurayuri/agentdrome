//! Typed management transactions. Browser input cannot nominate a CLI path,
//! invoke an arbitrary host operation, or supply a discovered manifest.
mod programs;
#[cfg(all(test, unix))]
mod tests;
pub use programs::WebCandidate;

use super::{Program, Registry, bad};
use crate::{Core, policy::Scope};
use agentdrome_contracts::{Binding, Fault, Invoke, Outcome, valid_id};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub enum WebChange {
    Enabled {
        id: String,
        enabled: bool,
    },
    Uninstall {
        id: String,
    },
    Suite {
        id: String,
        action: String,
        include: Vec<String>,
    },
    Dependency {
        id: String,
        capability: String,
        allow: bool,
    },
    Binding {
        target: Binding,
        remove: bool,
        scope: Scope,
    },
}

fn changed() -> Fault {
    Fault::new("conflict", "Plugin state changed. Review again.")
}

impl Registry {
    fn command(&self, change: &WebChange) -> Outcome<Invoke> {
        let request = match change {
            WebChange::Enabled { id, enabled } => Invoke::new(
                if *enabled {
                    "plugin.enable"
                } else {
                    "plugin.disable"
                },
                json!({"id":id}),
            ),
            WebChange::Uninstall { id } => Invoke::new("plugin.uninstall", json!({"id":id})),
            WebChange::Suite {
                id,
                action,
                include,
            } => Invoke::new(
                "plugin.suite",
                json!({"id": id,"action":action,"include":include}),
            ),
            WebChange::Dependency {
                id,
                capability,
                allow,
            } => {
                let p = self.plugin(id)?;
                let mut grants = p.info.grants.iter().collect::<BTreeSet<_>>();
                if *allow {
                    if !grants.insert(capability)
                        || self.dependency_providers(capability).next().is_none()
                    {
                        return Err(bad("An available, unapproved dependency is required"));
                    }
                } else if !grants.remove(capability) {
                    return Err(changed());
                }
                Invoke::new("plugin.authorize", json!({"id": id, "allow":grants}))
            }
            WebChange::Binding {
                target,
                remove,
                scope,
            } => {
                if !*remove {
                    let plugin = self.plugin(&target.plugin)?;
                    if plugin.info.status != "ready" {
                        return Err(bad("Enable the implementation separately before binding"));
                    }
                }
                // An application group and the default instance of a target
                // share the same wire address, but require different grants.
                let declared = self
                    .group(&target.capability)
                    .map_or(Scope::Target, |g| g.scope);
                let valid = *scope == declared
                    && match declared {
                        Scope::Global => target.app.is_empty() && target.instance.is_empty(),
                        Scope::Application => valid_id(&target.app) && target.instance == "default",
                        Scope::Target => valid_id(&target.app) && valid_id(&target.instance),
                    };
                let wildcard = *scope == Scope::Global
                    && *remove
                    && (target.app.is_empty() || target.instance.is_empty())
                    && self.config.bindings.contains(target);
                if !valid && !wildcard {
                    return Err(bad("Choose the declared binding scope"));
                }
                Invoke::new(
                    if *remove {
                        "plugin.unbind"
                    } else {
                        "plugin.bind"
                    },
                    json!(target),
                )
            }
        };
        Ok(request)
    }

    fn describe_change(&self, change: &WebChange, mut result: Value) -> Outcome<Value> {
        let id = match change {
            WebChange::Enabled { id, .. }
            | WebChange::Uninstall { id }
            | WebChange::Dependency { id, .. } => Some(id),
            WebChange::Binding { target, remove, .. } => {
                // Explicit scope trumps all implicit expansion and normalization.
                if result["bindings"].as_array().is_none_or(|rows| {
                    rows.iter().any(|b| {
                        b["app"] != target.app
                            || b["instance"] != target.instance
                            || b["plugin"] != target.plugin
                    })
                }) {
                    return Err(bad("The binding exceeds this target"));
                }
                result["changes_grants"] = json!(false);
                // The registry plan already identifies the exact prior rows,
                // including any old implementation replaced by a group bind.
                // Listing every use of this plugin would include other targets.
                result["affected_bindings"] =
                    result[if *remove { "bindings" } else { "replaced" }].clone();
                Some(&target.plugin)
            }
            WebChange::Suite { .. } => None,
        };
        if let Some(id) = id {
            let plugin = self.plugin(id)?;
            result["version"] = json!(plugin.info.manifest.version);
            result["sha256"] = json!(self.installed_digest(id));
            result["builtin"] = json!(plugin.is_distribution());
            result["current_enabled"] = json!(plugin.info.enabled);
            result["grants"] = json!(plugin.info.grants);
            if !matches!(change, WebChange::Binding { .. }) {
                result["affected_bindings"] = json!(
                    self.config
                        .bindings
                        .iter()
                        .filter(|b| &b.plugin == id)
                        .collect::<Vec<_>>()
                );
            }
            result["data_retained"] = json!(true);
        }
        if let WebChange::Dependency {
            capability, allow, ..
        } = change
        {
            result["capability"] = json!(capability);
            result["allow"] = json!(allow);
            result["providers"] = json!(
                self.dependency_providers(capability)
                    .map(|p| {
                        let c = p.info.manifest.find(capability).expect("provider");
                        json!({"id":p.id(),"visibility":c.visibility,"effect":c.effect,
                    "sha256":self.installed_digest(p.id()),"version":p.info.manifest.version})
                    })
                    .collect::<Vec<_>>()
            );
        }
        result["generation"] = json!(self.generation);
        Ok(result)
    }
}

impl Core {
    /// Require an explicit binding and pin its registered external program.
    /// The caller supplies this generation to builtin_apply and rechecks the
    /// bytes under that gate. Paths never cross the host API.
    pub async fn verify_web_binding(
        &self,
        req: &Invoke,
        id: &str,
        expected: &str,
        generation: u64,
    ) -> Outcome<impl Fn() -> Outcome<()> + Send + Sync + use<>> {
        let registry = self.registry.read().await;
        let selected = registry.select(req)?;
        if registry.generation != generation
            || selected.id() != id
            || selected.is_distribution()
            || !registry.has_binding(req)
            || registry.installed_digest(id) != Some(expected)
        {
            return Err(changed());
        }
        let Program::ProcessV1 { exe, .. } = &selected.program else {
            return Err(changed());
        };
        let exe = exe.clone();
        let expected = expected.to_owned();
        let verify = move || {
            if !std::fs::symlink_metadata(&exe).is_ok_and(|m| m.is_file())
                || super::digest(&exe)? != expected
            {
                return Err(changed());
            }
            Ok(())
        };
        verify()?;
        Ok(verify)
    }

    pub async fn web_plugins(&self) -> Value {
        let registry = self.registry.read().await;
        let implementations = registry.plugins.values().map(|p| {
            let m = &p.info.manifest;
            let capabilities = m.capabilities.iter().map(|c| {
                let scope = registry.group(&c.id).map_or(Scope::Target, |g| g.scope);
                let bindable = !registry.direct.contains(c.id.as_str())
                    && !registry.migration_required(&c.id)
                    && !registry.builtin_only.contains_key(c.id.as_str());
                json!({"id":c.id,"version":c.version,"visibility":c.visibility,"inject":c.inject,
                    "effect":c.effect,"scope":scope,"bindable":bindable})
            }).collect::<Vec<_>>();
            let previous = registry.config.previous.get(p.id()).map(|v|
                json!({"version":v.manifest.version,"sha256":v.hash}));
            #[cfg(target_os = "linux")]
            let package = registry.package_owner(p.id());
            #[cfg(not(target_os = "linux"))]
            let package = None::<&str>;
            json!({"id":p.id(),"name":m.name,"version":m.version,"builtin":p.is_distribution(),
                "package":package,"source":p.info.source,"execution":p.info.execution,
                "enabled":p.info.enabled,"status":p.info.status,"sha256":registry.installed_digest(p.id()),
                "permissions":m.permissions,"requires":m.requires,"grants":p.info.grants,
                "missing_grants":registry.missing_grants(p),"apps":m.apps,"instances":m.instances,
                "capabilities":capabilities,"previous":previous})
        }).collect::<Vec<_>>();
        json!({"plugins":implementations,"bindings":registry.config.bindings,
            "suites":registry.suite_list(),"generation":registry.generation})
    }

    /// Recompute and compare the complete plan under the same mutation gate as
    /// legacy callers. Recheck the outer session immediately before publication.
    pub async fn web_change(
        &self,
        change: WebChange,
        approved: Option<&Value>,
        admit: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let _drain = if let Some(plan) = approved {
            admit()?;
            let req = self.registry.read().await.command(&change)?;
            self.drain_selection(&req, plan["generation"].as_u64().ok_or_else(changed)?)
                .await?
        } else {
            None
        };
        let _gate = if approved.is_some() {
            Some(self.mutation.write().await)
        } else {
            None
        };
        let req = self.registry.read().await.command(&change)?;
        if let Some(checker) = self.checker(&req) {
            admit()?;
            let (draft, summary) = self
                .checked_binding(&req, checker, approved.is_some())
                .await?;
            let mut registry = self.registry.write().await;
            if draft.generation != registry.generation {
                return Err(changed());
            }
            let mut report = registry.describe_change(&change, summary)?;
            report["impact"] = registry.change_impact(
                &self.grants,
                &self.node.id,
                &change,
                &req,
                &report,
                Some(&draft),
            )?;
            if let Some(approved) = approved {
                if report != *approved || report["review"]["safe"] != true {
                    return Err(changed());
                }
                admit()?;
                registry.publish_binding(&self.store, draft)?;
            }
            return Ok(report);
        }
        let mut registry = self.registry.write().await;
        let summary = registry.manage(&self.store, &req, false)?;
        let mut report = registry.describe_change(&change, summary)?;
        report["impact"] =
            registry.change_impact(&self.grants, &self.node.id, &change, &req, &report, None)?;
        if let Some(approved) = approved {
            if report != *approved {
                return Err(changed());
            }
            admit()?;
            registry.manage(&self.store, &req, true)?;
        }
        Ok(report)
    }
}
