//! A package page without an application has a canonical default instance.
//! Binding that target affects every application, so it always requires
//! global approval even though the capability normally has target scope.
use super::{Registry, Scope, bad};
use agentdrome_contracts::{Binding, Capability, Manifest, Outcome, Visibility, valid_id};

impl Registry {
    pub(super) fn web_bindable(&self, id: &str) -> bool {
        !self.direct.contains(id)
            && !self.migration_required(id)
            && !self.builtin_only.contains_key(id)
    }

    pub(super) fn default_bindable(&self, m: &Manifest, cap: &Capability) -> bool {
        m.apps.is_empty()
            && (m.instances.is_empty() || m.instances.iter().any(|i| i == "default"))
            && cap.visibility == Visibility::Public
            && self.group(&cap.id).is_none()
            && self.web_bindable(&cap.id)
            && !self.host_only(&cap.id)
            && self.web_package(&m.id).is_some()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn web_package(&self, id: &str) -> Option<&str> {
        self.package_owner(id)
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn web_package(&self, _: &str) -> Option<&str> {
        None
    }

    pub(super) fn check_web_binding(
        &self,
        target: &Binding,
        scope: Scope,
        remove: bool,
    ) -> Outcome<()> {
        if remove
            && scope == Scope::Global
            && (target.app.is_empty() || target.instance.is_empty())
            && self.config.bindings.contains(target)
        {
            // Existing wildcard bindings can be removed even after disablement.
            return Ok(());
        }
        if !remove {
            let plugin = self.plugin(&target.plugin)?;
            if plugin.info.status != "ready" {
                return Err(bad("Enable the implementation separately before binding"));
            }
            let m = &plugin.info.manifest;
            if scope == Scope::Global
                && target.app.is_empty()
                && target.instance == "default"
                && m.find(&target.capability)
                    .is_some_and(|c| self.default_bindable(m, c))
            {
                return Ok(());
            }
        }
        // An application group and the default instance of a target
        // share the same wire address, but require different grants.
        let declared = self
            .group(&target.capability)
            .map_or(Scope::Target, |g| g.scope);
        let valid = scope == declared
            && match declared {
                Scope::Global => target.app.is_empty() && target.instance.is_empty(),
                Scope::Application => valid_id(&target.app) && target.instance == "default",
                Scope::Target => valid_id(&target.app) && valid_id(&target.instance),
            };
        if !valid {
            return Err(bad("Choose the declared binding scope"));
        }
        Ok(())
    }
}
