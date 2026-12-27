//! Route within exactly one execution host. No discovery, I/O or grants
//! take place here. In particular, an explicit owner is a constraint, not
//! a preference to be discarded if its program is unavailable.
mod dependencies;
mod graph;
pub(crate) use dependencies::Target;
mod report;
#[cfg(test)]
mod tests;

use super::{Plugin, Registry, Settings, bad};
use crate::policy::{Group, Scope};
use agentdrome_contracts::{Binding, Capability, Fault, Invoke, Outcome};

#[derive(Clone, Copy)]
enum Owner<'a> {
    Binding(&'a Binding),
    Target(&'a str),
}

impl<'a> Owner<'a> {
    fn id(self) -> &'a str {
        match self {
            Self::Binding(row) => &row.plugin,
            Self::Target(id) => id,
        }
    }
}

pub(crate) struct Service<'a> {
    pub provider: &'a Plugin,
    pub capability: &'a Capability,
    owner: Option<Owner<'a>>,
}

impl Service<'_> {
    pub(crate) fn bound(&self) -> bool {
        self.owner.is_some()
    }
}

impl Registry {
    pub(super) fn owner(&self, req: &Invoke, group: Option<Group>) -> Outcome<Option<&str>> {
        self.owner_in(&self.config, req, group)
    }

    pub(super) fn owner_in<'a>(
        &'a self,
        config: &'a Settings,
        req: &Invoke,
        group: Option<Group>,
    ) -> Outcome<Option<&'a str>> {
        Ok(self.effective_in(config, req, group)?.map(Owner::id))
    }

    /// Use the same owner for all group members, even when only a sibling
    /// was bound by an earlier release. An empty instance is intentional in
    /// migration preflights: it matches only wildcard rules.
    fn effective_in<'a>(
        &'a self,
        config: &'a Settings,
        req: &Invoke,
        group: Option<Group>,
    ) -> Outcome<Option<Owner<'a>>> {
        let scope = group.map_or(Scope::Target, |g| g.scope);
        if scope == Scope::Application && (req.app.is_empty() || req.instance != "default") {
            return Err(bad("此能力组需要指定应用并使用 default 实例"));
        }
        let mut owner: Option<&Binding> = None;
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
                conflict |= previous.plugin != b.plugin;
                // Prefer the member's own row for explanations, preserving
                // the ability to resolve older, sibling-only registrations.
                if previous.plugin == b.plugin && b.capability == req.capability {
                    owner = Some(b);
                }
            } else if owner.is_none() || best < score {
                owner = Some(b);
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
        Ok(owner.map(Owner::Binding).or_else(|| {
            let key = (*group?.members.first()?, req.app.as_str());
            self.target_owners.get(&key).copied().map(Owner::Target)
        }))
    }

    pub(crate) fn has_binding(&self, req: &Invoke) -> bool {
        self.owner(req, self.group(&req.capability))
            .is_ok_and(|v| v.is_some())
    }

    pub fn select(&self, req: &Invoke) -> Outcome<&Plugin> {
        Ok(self.resolve(req, 1)?.provider)
    }

    /// The version is the requested capability's contract, independent
    /// of the package version and transport protocol. All v1 callers use 1.
    pub(crate) fn resolve(&self, req: &Invoke, version: u16) -> Outcome<Service<'_>> {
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
        let via = self.effective_in(&self.config, req, group)?;
        let owner = via.map(Owner::id);
        if owner.is_none()
            && self.stateful.contains(req.capability.as_str())
            && !self.builtin_only.contains_key(req.capability.as_str())
        {
            return Err(Fault::new(
                "unavailable",
                "Missing owner of a protected global store",
            ));
        }
        if let Some(&expected) = self.builtin_only.get(req.capability.as_str())
            && (owner != Some(expected) || !self.plugin(expected)?.is_distribution())
        {
            return Err(Fault::new(
                "unavailable",
                "The trusted built-in owner is missing or the binding differs",
            ));
        }
        if let Some(id) = owner {
            let provider = self.plugin(id)?;
            let capability = eligible(provider, req, version, group).map_err(|reason| {
                let message = if reason == "version_mismatch" {
                    "Bound plugin does not support this capability version"
                } else {
                    "Bound plugin is unavailable or incomplete for this target"
                };
                Fault::new("unavailable", message)
            })?;
            return Ok(Service {
                provider,
                capability,
                owner: via,
            });
        }

        let mut choices = self.plugins.values().filter_map(|provider| {
            eligible(provider, req, version, group)
                .ok()
                .map(|capability| Service {
                    provider,
                    capability,
                    owner: None,
                })
        });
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
}

/// Stable diagnostic reasons come from the exact predicate used for routing.
pub(super) fn eligible<'a>(
    plugin: &'a Plugin,
    req: &Invoke,
    version: u16,
    group: Option<Group>,
) -> Result<&'a Capability, &'static str> {
    let info = &plugin.info;
    let manifest = &info.manifest;
    let cap = manifest.find(&req.capability).ok_or("capability_missing")?;
    if !info.enabled {
        return Err("disabled");
    }
    if info.status != "ready" {
        return Err("unavailable");
    }
    if cap.version != version {
        return Err("version_mismatch");
    }
    plugin.check_target(req)?;
    if group.is_some_and(|g| g.incompatibility(manifest).is_some()) {
        return Err("incomplete_group");
    }
    Ok(cap)
}

impl Plugin {
    pub(super) fn supports(&self, req: &Invoke) -> bool {
        self.info.manifest.find(&req.capability).is_some() && self.check_target(req).is_ok()
    }

    fn check_target(&self, req: &Invoke) -> Result<(), &'static str> {
        let manifest = &self.info.manifest;
        if !manifest.apps.is_empty() && !req.app.is_empty() && !manifest.apps.contains(&req.app) {
            return Err("unsupported_app");
        }
        if !manifest.instances.is_empty() && !manifest.instances.contains(&req.instance) {
            return Err("unsupported_instance");
        }
        Ok(())
    }
}
