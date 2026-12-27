//! Derive only dispatch-visible state from a validated management plan.
//! The commands' existing publish paths retain all admission and file checks.
use super::*;
use crate::registry::{WebChange, release::Version};

impl Registry {
    pub(super) fn projected_enabled(&mut self, id: &str, enabled: bool) -> Outcome<()> {
        let plugin = self
            .plugins
            .get_mut(id)
            .ok_or_else(|| bad("Missing plugin in reviewed operation"))?;
        plugin.info.enabled = enabled;
        if plugin.info.status != "failed" {
            plugin.info.status = if enabled { "ready" } else { "disabled" }.into();
        }
        Ok(())
    }

    pub(in crate::registry) fn change_impact(
        &self,
        grants: &Grants,
        node: &str,
        change: &WebChange,
        request: &Invoke,
        report: &Value,
        checked: Option<&Registry>,
    ) -> Outcome<Value> {
        if let WebChange::Binding { target, scope, .. } = change {
            let focus = match scope {
                Scope::Global => Focus::All,
                Scope::Application => Focus::Application(&target.app),
                Scope::Target => Focus::Instance(&target.app, &target.instance),
            };
            // A checker can propose additional changes. Reuse its exact draft
            // and do not call it again or infer routes from a summary.
            let proposed;
            let next = if let Some(draft) = checked {
                draft
            } else {
                proposed = self.route_candidate(request, false)?;
                &proposed
            };
            return self.impact(next, grants, node, focus);
        }
        let mut next = self.clone();
        match change {
            WebChange::Enabled { id, enabled } => next.projected_enabled(id, *enabled)?,
            WebChange::Dependency { id, .. } => {
                let allowed: Vec<String> =
                    serde_json::from_value(report["next"].clone()).map_err(internal_error)?;
                next.plugins
                    .get_mut(id)
                    .ok_or_else(|| bad("Missing dependency owner"))?
                    .info
                    .grants = allowed;
            }
            WebChange::Uninstall { id } => {
                next.plugins.remove(id);
            }
            WebChange::Suite { .. } => {
                if report["ready"] == true {
                    for (field, enabled) in [("enable", true), ("disable", false)] {
                        let members: Vec<String> = serde_json::from_value(report[field].clone())
                            .map_err(internal_error)?;
                        for id in members {
                            next.projected_enabled(&id, enabled)?;
                        }
                    }
                }
            }
            WebChange::Binding { .. } => unreachable!(),
        }
        self.impact(&next, grants, node, Focus::All)
    }

    pub(in crate::registry) fn program_impact(
        &self,
        grants: &Grants,
        node: &str,
        version: &Version,
        replace: bool,
    ) -> Outcome<Value> {
        let mut next = self.clone();
        let id = &version.manifest.id;
        // A new single-file installation is always disabled and has no grants.
        if replace {
            let plugin = next
                .plugins
                .get_mut(id)
                .ok_or_else(|| bad("Missing replacement target"))?;
            plugin.info.manifest = version.manifest.clone();
            plugin.info.grants.clear();
            plugin.info.error = None;
            plugin.info.status = if plugin.info.enabled {
                "ready"
            } else {
                "disabled"
            }
            .into();
            next.config
                .installed
                .insert(id.clone(), version.hash.clone());
        }
        self.impact(&next, grants, node, Focus::All)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn package_impact(
        &self,
        grants: &Grants,
        node: &str,
        plan: &mut crate::registry::packages::PackagePlan,
    ) -> Outcome<()> {
        plan.report["impact"] = self.impact(&plan.draft, grants, node, Focus::All)?;
        Ok(())
    }
}
