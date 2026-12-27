//! Project the same scoped selection used for dispatch. This projection runs
//! at configuration publication, so it never opens files or invokes a plugin.
//! Each actual call and diagnostic independently rechecks the pinned bytes.
use super::{Registry, eligible};
use crate::{
    Grants,
    lifecycle::{
        ServiceKey,
        graph::{Address, Projection},
    },
};
use agentdrome_contracts::Effect;
use std::collections::BTreeSet;

impl Registry {
    pub(crate) fn projection(&self, grants: &Grants, addr: &Address) -> Projection {
        let req = addr.request();
        let Ok(service) = self.resolve(&req, addr.version) else {
            return Projection::default();
        };
        let id = service.provider.id();
        let mut view = Projection {
            selected: Some(ServiceKey::for_request(&addr.node, &req, id, addr.version)),
            revision: self.installed_digest(id).map(str::to_owned),
            withdrawal: self
                .revocations
                .borrow()
                .get(id)
                .copied()
                .unwrap_or_default(),
            allowed: true,
            ..Projection::default()
        };
        for name in &service.capability.inject {
            if self.host_only(name) {
                view.allowed = false;
                continue;
            }
            let child = addr.dependency(name);
            view.allowed &= self
                .resolve(&child.request(), child.version)
                .is_ok_and(|dependency| {
                    dependency.injectable(
                        service.provider,
                        grants,
                        service.capability.effect == Effect::Read,
                    )
                });
            view.dependencies.insert(child);
        }
        view
    }

    /// Only changed providers, their potential targets, and changed owners
    /// can invalidate a selection. A global edit must not restart a more
    /// specific binding that still resolves to the same provider.
    pub(crate) fn affected<'a>(
        &'a self,
        old: &'a Registry,
    ) -> impl Fn(&Address, &Projection) -> bool + 'a {
        let bindings = self.config.bindings != old.config.bindings;
        let providers: BTreeSet<_> = self
            .plugins
            .keys()
            .chain(old.plugins.keys())
            .filter(|id| match (self.plugins.get(*id), old.plugins.get(*id)) {
                (Some(now), Some(was)) => {
                    now.info.enabled != was.info.enabled
                        || now.info.status != was.info.status
                        || now.info.manifest != was.info.manifest
                        || now.info.grants != was.info.grants
                        || self.installed_digest(id) != old.installed_digest(id)
                }
                _ => true,
            })
            .collect();
        move |addr, view| {
            if view
                .selected
                .as_ref()
                .is_some_and(|key| providers.contains(&key.plugin))
            {
                return true;
            }
            let group = self.group(&addr.capability);
            let req = addr.request();
            let owner = self.owner(&req, group).ok();
            if bindings && owner != old.owner(&req, group).ok() {
                return true;
            }
            providers.iter().any(|id| {
                if let Some(Some(pinned)) = owner {
                    return *id == pinned;
                }
                [self, old].into_iter().any(|registry| {
                    registry
                        .plugins
                        .get(*id)
                        .is_some_and(|p| eligible(p, &req, addr.version, group).is_ok())
                })
            })
        }
    }
}
