//! One-time policy defaults. Discover plugins first so a newly protected
//! catalog can keep its pre-upgrade implicit owner, including an external one.
use super::{BTreeSet, Binding, Grants, Group, Outcome, Registry, Scope, bad, valid_id};

impl Registry {
    fn initial_global_owner(
        &self,
        initial: &str,
        members: &'static [&'static str],
    ) -> Option<String> {
        let group = Group {
            members,
            scope: Scope::Global,
        };
        let mut candidates = self.plugins.values().filter(|p| {
            if !p.info.enabled {
                return false;
            }
            let manifest = self
                .config
                .manifests
                .get(p.id())
                .unwrap_or(&p.info.manifest);
            group.incompatibility(manifest).is_none() || p.id() == initial
        });
        let first = candidates.next();
        if candidates.next().is_some() {
            return None;
        }
        if let Some(found) = first {
            if self.config.name_conflicts.contains(found.id()) {
                return None;
            }
            return Some(found.id().to_owned());
        }
        // On a new installation reserve the bundled store even if its
        // executable is missing. Re-enabling it must not uncover a new store.
        self.config.installed.is_empty().then(|| initial.to_owned())
    }

    pub(super) fn seed_defaults(&mut self, policy: &Grants) -> Outcome<bool> {
        let mut seeded = false;
        let mut defaults = BTreeSet::new();
        for default in &policy.defaults {
            let (initial, members) = (default.initial, default.members);
            let (scope, app, instance) = match default.application {
                Some(app) if valid_id(app) => (Scope::Application, app, "default"),
                Some(_) => return Err(bad("Invalid default application")),
                None => (Scope::Global, "", ""),
            };
            if !valid_id(initial)
                || !self
                    .groups
                    .iter()
                    .any(|g| g.scope == scope && g.members == members)
            {
                return Err(bad(
                    "Default binding requires a complete group of matching scope",
                ));
            }
            if !defaults.insert((members[0], app)) {
                return Err(bad("Duplicate default binding"));
            }
            // Keep the original marker for global groups. Neither an app nor
            // a capability name can contain the separator.
            let marker = if app.is_empty() {
                members[0].to_owned()
            } else {
                format!("{}@{app}", members[0])
            };
            if self.config.name_conflicts.contains(initial)
                || self.config.initialized.contains(&marker)
            {
                continue;
            }
            if !self.config.bindings.iter().any(|b| {
                members.contains(&b.capability.as_str())
                    && (app.is_empty() || b.app.is_empty() || b.app == app)
            }) {
                let plugin = if scope == Scope::Global && self.stateful.contains(members[0]) {
                    // A missing binding after a recorded transfer is data
                    // loss, not an opportunity to select a former owner.
                    if members.iter().any(|id| self.config.migrated.contains(*id)) {
                        continue;
                    }
                    let Some(owner) = self.initial_global_owner(initial, members) else {
                        // The old registry never selected one owner. Leave
                        // the rest of the host available for local repair.
                        continue;
                    };
                    owner
                } else {
                    initial.to_owned()
                };
                self.config
                    .bindings
                    .extend(members.iter().map(|id| Binding {
                        capability: (*id).into(),
                        plugin: plugin.clone(),
                        app: app.into(),
                        instance: instance.into(),
                    }));
            }
            self.config.initialized.insert(marker);
            seeded = true;
        }
        Ok(seeded)
    }
}
