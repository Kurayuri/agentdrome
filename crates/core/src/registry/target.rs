//! A protected target can have a multi-purpose default plugin. Moving one
//! family must not disable that plugin's other services, enable unrelated
//! capabilities in a candidate, or affect any other application.
use super::{Plugin, Registry, bad};
use crate::{Transfer, policy::Scope};
use agentdrome_contracts::{Binding, Effect, Invoke, Outcome, Visibility};
use serde_json::Value;

impl Registry {
    /// Prepare a draft only. The caller publishes it after independent
    /// readback, while still holding the mutation gate.
    pub(crate) fn target_transfer(&self, op: &Transfer<'_>, app: &str) -> Outcome<Self> {
        let group = op
            .group
            .first()
            .and_then(|first| self.group(first))
            .filter(|g| g.scope == Scope::Target && g.members == op.group && op.optional.is_empty())
            .ok_or_else(|| bad("Expected one complete protected target group"))?;
        let initial = self
            .target_owners
            .get(&(group.members[0], app))
            .copied()
            .ok_or_else(|| bad("Missing protected target"))?;
        let source = self.plugin(op.from)?;
        let destination = self.plugin(op.to)?;
        let native = self.plugin(initial)?;
        if !native.is_distribution() || native.info.status == "failed" {
            return Err(bad(
                "Restore the original protected target before migrating",
            ));
        }
        let mut request = Invoke::new(group.members[0], Value::Null).app(app);
        // All instances, including future ones, share the same index. A
        // matching default instance alone is not evidence of sole ownership.
        request.instance.clear();
        if self.owner(&request, Some(group))? != Some(op.from)
            || self.config.bindings.iter().any(|b| {
                group.members.contains(&b.capability.as_str())
                    && (b.app.is_empty() || b.app == app && b.plugin != op.from)
            })
        {
            return Err(bad("Cannot migrate a split or wildcard target store"));
        }
        request.instance = "default".into();
        if self.select(&request)?.id() != op.from {
            return Err(bad("Source must own all instances of this application"));
        }
        let check = |p: &Plugin| -> Outcome<()> {
            let manifest = &p.info.manifest;
            if manifest.apps != [app]
                || group.incompatibility(manifest).is_some()
                || !p.supports(&request)
                || manifest.instances.len() != native.info.manifest.instances.len()
                || native
                    .info
                    .manifest
                    .instances
                    .iter()
                    .any(|i| !manifest.instances.contains(i))
            {
                return Err(bad("Expected one application and a complete target group"));
            }
            if p.id() == initial {
                // Do not silently enable a previously disabled native plugin.
                if p.info.status != "ready" {
                    return Err(bad(
                        "Enable the trusted default owner before returning to it",
                    ));
                }
            } else if manifest.capabilities.iter().any(|c| {
                !group.members.contains(&c.id.as_str()) && c.id != op.export && c.id != op.restore
            }) {
                return Err(bad(
                    "A target replacement must only provide the selected group",
                ));
            }
            // A migration must never cause writes or refreshes in other
            // groups. Target adapters depend only on public metadata reads.
            for id in &manifest.requires {
                let lookup = Invoke::new(id, Value::Null).app(app);
                let cap = self.select(&lookup)?.capability(id)?;
                if !native.info.manifest.requires.contains(id)
                    || cap.effect != Effect::Read
                    || cap.visibility != Visibility::Public
                {
                    return Err(bad("A target transfer requires public read dependencies"));
                }
            }
            Ok(())
        };
        check(source)?;
        check(destination)?;
        if op.to != initial && destination.info.enabled {
            return Err(bad("Disable the candidate before transferring this target"));
        }
        let mut next = self.clone();
        for (id, enabled) in [(op.from, op.from == initial), (op.to, true)] {
            let plugin = next.plugins.get_mut(id).expect("validated target");
            next.config.suites.release(id);
            if enabled {
                next.config.disabled.remove(id);
            } else {
                next.config.disabled.insert(id.to_owned());
            }
            plugin.info.enabled = enabled;
            plugin.info.status = if enabled { "ready" } else { "disabled" }.into();
        }
        // preserve_targets() protects these app bindings against ordinary
        // bind/unbind. Do not add a global migration lock for unrelated apps.
        next.config
            .bindings
            .retain(|b| b.app != app || !group.members.contains(&b.capability.as_str()));
        for id in group.members {
            next.config.bindings.push(Binding {
                capability: (*id).to_owned(),
                app: app.to_owned(),
                instance: String::new(),
                plugin: op.to.to_owned(),
            });
        }
        Ok(next)
    }
}
