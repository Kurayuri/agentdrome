//! A preview resolves the complete previous/candidate pair and all grants, but
//! never creates a staging path, starts a program or publishes an activation.
use super::*;

fn differences(old: &[String], new: &[String]) -> Value {
    let before: BTreeSet<_> = old.iter().collect();
    let after: BTreeSet<_> = new.iter().collect();
    json!({"previous":before,"proposed":after,
        "added":after.difference(&before).collect::<Vec<_>>(),
        "removed":before.difference(&after).collect::<Vec<_>>()})
}

fn newer(next: &str, current: &str) -> bool {
    // Both declarations have passed the three-integer package parser.
    let number = |part: &str| part.parse::<u64>().ok();
    next.split('.')
        .map(number)
        .cmp(current.split('.').map(number))
        .is_gt()
}

impl Registry {
    fn changes(&self, draft: &Registry, old: Option<&Release>, next: Option<&Release>) -> Value {
        let ids: BTreeSet<_> = old
            .into_iter()
            .chain(next)
            .flat_map(|release| &release.manifest.components)
            .map(|member| &member.manifest.id)
            .collect();
        let changes = ids.into_iter().map(|id| {
            let before = old.and_then(|release| release.component(id));
            let after = next.and_then(|release| release.component(id));
            self.component_change(draft, id, before, after)
        });
        Value::Array(changes.collect())
    }

    fn component_change(
        &self,
        draft: &Registry,
        id: &str,
        before: Option<&Component>,
        after: Option<&Component>,
    ) -> Value {
        let active = self.plugins.get(id);
        let proposed = draft.plugins.get(id);
        let old_hash = self.installed_digest(id);
        let new_hash = draft.installed_digest(id);
        let action = match (before, after) {
            (None, _) => "add",
            (_, None) => "remove",
            _ if before == after && old_hash == new_hash => "keep",
            _ => "replace",
        };
        let owner = after.or(before).expect("member from the union");
        let bindings: Vec<_> = self
            .config
            .bindings
            .iter()
            .filter(|b| b.plugin == id)
            .collect();
        let diff = |values: fn(&Component) -> &[String]| {
            differences(before.map_or(&[], values), after.map_or(&[], values))
        };
        json!({
            "id": id, "action": action, "runtime": owner.runtime, "entry": owner.entry,
            "current_sha256": old_hash, "sha256": new_hash,
            "enabled": active.is_some_and(|p| p.info.enabled),
            "next_enabled": proposed.is_some_and(|p| p.info.enabled),
            "current_grants": active.map(|p| &p.info.grants).cloned().unwrap_or_default(),
            "next_grants": proposed.map(|p| &p.info.grants).cloned().unwrap_or_default(),
            "permissions": diff(|c| &c.manifest.permissions),
            "requires": diff(|c| &c.manifest.requires),
            "bindings": bindings
        })
    }

    pub(crate) fn package_plan(
        &self,
        store: &Store,
        node: &str,
        change: PackageChange,
    ) -> Outcome<PackagePlan> {
        self.config.package_members()?;
        let home = store.home();
        let id = match &change {
            PackageChange::Install(c) => c.manifest().id.clone(),
            PackageChange::Rollback(id) | PackageChange::Uninstall(id) => id.clone(),
        };
        if !valid_id(&id)
            || self
                .config
                .packages
                .keys()
                .any(|other| other != &id && other.eq_ignore_ascii_case(&id))
        {
            return Err(bad("Invalid or duplicate package identifier"));
        }
        let original = self.config.packages.get(&id);
        let current = original.map(|record| &record.active);
        let healthy = current.is_some_and(|r| r.read(home).is_ok());
        let (action, input) = match change {
            PackageChange::Install(c) => {
                let action = if let Some(old) = current {
                    if !healthy || !newer(&c.manifest().version, &old.manifest.version) {
                        return Err(bad(
                            "An upgrade needs a verified installation and a newer package version",
                        ));
                    }
                    "upgrade"
                } else {
                    "install"
                };
                (action, Some(c))
            }
            PackageChange::Rollback(_) => {
                let previous = original
                    .and_then(|r| r.previous.as_ref())
                    .ok_or_else(|| bad("No previous package version"))?;
                ("rollback", Some(Arc::new(previous.read(home)?)))
            }
            PackageChange::Uninstall(_) => {
                if current.is_none() {
                    return Err(bad("Directory package is not installed"));
                }
                ("uninstall", None)
            }
        };
        let next = input.as_deref().map(Release::from);
        let record = next.clone().map(|active| Record {
            active,
            previous: current.filter(|_| healthy).cloned(),
        });
        let draft = self.proposed_package(home, &id, current, record)?;
        let drain: Vec<_> = current
            .into_iter()
            .flat_map(|r| &r.manifest.components)
            .map(|c| c.manifest.id.clone())
            .collect();
        // A one-shot CLI process starts a fresh in-memory generation. Its
        // approval must also bind the complete persistent registry.
        let settings = stamp(&self.config)?;
        let report = json!({
            "action":action,"node":node,"id":id,"generation":self.generation,
            "registry_digest":hex::encode(settings),
            "current":current,"current_verified":healthy,"next":next,
            "sha256":next.as_ref().map(|r|&r.sha256),
            "size":input.as_ref().map(|c|c.size()),
            "components":self.changes(&draft,current,next.as_ref()),
            "drain":drain,"ready":true,"changes_bindings":false,"data_retained":true
        });
        Ok(PackagePlan {
            report,
            drain,
            home: home.into(),
            id,
            input,
            draft,
            settings,
            original: original.cloned(),
            rollback: action == "rollback",
        })
    }
}
