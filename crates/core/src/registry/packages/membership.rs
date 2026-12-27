//! Build a detached registry. The active registration is never edited while
//! checking names, old bindings and changes to a component's authority.
use super::*;
use crate::registry::Plugin;
use agentdrome_contracts::{PluginInfo, PluginSource};

pub(super) fn retained(home: &Path, id: &str) -> bool {
    ["data", "cordis"].iter().any(|dir| {
        for path in [home.join(dir), home.join(dir).join(id)] {
            match path.symlink_metadata() {
                Ok(meta) if meta.is_dir() => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
                _ => return true,
            }
        }
        true
    })
}

fn expands(old: &Component, new: &Component) -> bool {
    let a = &old.manifest;
    let b = &new.manifest;
    new.runtime != old.runtime
        || b.apps != a.apps
        || b.instances != a.instances
        || b.permissions.iter().any(|p| !a.permissions.contains(p))
        || b.requires.iter().any(|p| !a.requires.contains(p))
        || b.capabilities.iter().any(|cap| {
            a.find(&cap.id).is_none_or(|prior| {
                (prior.version, &prior.effect, &prior.visibility)
                    != (cap.version, &cap.effect, &cap.visibility)
            })
        })
}

fn preserves_scope(bound: &str, before: &[String], after: &[String]) -> bool {
    // A stored wildcard covers the declared targets. Keep it only when
    // the declaration is unchanged, including the unrestricted case.
    if bound.is_empty() {
        before == after
    } else {
        after.is_empty() || after.iter().any(|target| target == bound)
    }
}

impl Registry {
    fn check_new_member(&self, home: &Path, owner: &str, member: &Component) -> Outcome<()> {
        let id = &member.manifest.id;
        let prior = self.config.package_retained.get(id);
        if self
            .plugins
            .keys()
            .any(|name| name.eq_ignore_ascii_case(id))
            || self.config.installed.contains_key(id)
            || self.config.previous.contains_key(id)
            || self.config.manifests.contains_key(id)
            || self.config.grants.contains_key(id)
            || self.config.bindings.iter().any(|b| &b.plugin == id)
            || self.config.disabled.contains(id)
            || (prior.is_none_or(|p| p != owner) && retained(home, id))
        {
            return Err(bad(
                "Component name or state belongs to a different installation",
            ));
        }
        Ok(())
    }

    fn check_member(
        &self,
        old: Option<&Component>,
        new: &Component,
        replacement: bool,
    ) -> Outcome<()> {
        let m = &new.manifest;
        self.compatible(m)?;
        if self.name_conflict(&m.id).is_some()
            || m.capabilities.iter().any(|c| {
                self.builtin_only.contains_key(c.id.as_str())
                    // The existing ProcessV1 contract allows a reviewed
                    // implementation with the host's exact visibility.
                    // No script service or dependency may acquire it.
                    || (new.runtime == PackageRuntime::Cordis && self.host_only(&c.id))
                    || self
                        .group(&c.id)
                        .is_some_and(|g| g.incompatibility(m).is_some())
            })
            || m.requires.iter().any(|id| self.host_only(id))
        {
            return Err(bad(
                "Host-reserved component, name conflict or incomplete capability group",
            ));
        }
        for binding in self.config.bindings.iter().filter(|b| b.plugin == m.id) {
            let cap = &binding.capability;
            if m.find(cap).is_none()
                || old.is_none_or(|prior| {
                    let prev = &prior.manifest;
                    prev.find(cap) != m.find(cap)
                        || !preserves_scope(&binding.app, &prev.apps, &m.apps)
                        || !preserves_scope(&binding.instance, &prev.instances, &m.instances)
                })
                || (replacement && self.migration_required(cap))
            {
                return Err(bad(
                    "Changing a bound capability requires an explicit unbind or verified transfer",
                ));
            }
        }
        Ok(())
    }

    fn detach(&mut self, old: &Release, next: Option<&Release>, home: &Path) -> Outcome<()> {
        for member in &old.manifest.components {
            let id = &member.manifest.id;
            self.plugins.remove(id);
            if next.is_some_and(|r| r.component(id).is_some()) {
                continue;
            }
            let config = &mut self.config;
            if !config.disabled.contains(id) || config.bindings.iter().any(|b| &b.plugin == id) {
                return Err(bad("Disable and unbind a component before removing it"));
            }
            config.suites.release(id);
            config.disabled.remove(id);
            config.installed.remove(id);
            config.manifests.remove(id);
            config.grants.remove(id);
            config.unregistered.insert(id.clone());
            if retained(home, id) {
                config
                    .package_retained
                    .insert(id.clone(), old.manifest.id.clone());
            }
        }
        Ok(())
    }

    pub(super) fn proposed_package(
        &self,
        home: &Path,
        id: &str,
        current: Option<&Release>,
        next: Option<Record>,
    ) -> Outcome<Self> {
        let mut draft = self.clone();
        draft.generation = self.generation.checked_add(1).ok_or_else(changed)?;
        if let Some(old) = current {
            draft.detach(old, next.as_ref().map(|r| &r.active), home)?;
        }
        draft.config.packages.remove(id);
        let Some(record) = next else { return Ok(draft) };
        let release = &record.active;
        for member in &release.manifest.components {
            let m = &member.manifest;
            let name = &m.id;
            let prior = current.and_then(|r| r.component(name));
            let digest = release.digest(member)?;
            if prior.is_none() {
                self.check_new_member(home, id, member)?;
            }
            let replacement = prior != Some(member) || self.installed_digest(name) != Some(digest);
            draft.check_member(prior, member, replacement)?;
            let program = release.program(home, member, true)?;
            let settings = &mut draft.config;
            // Grants are approvals of this declaration and these bytes. In
            // particular a rollback must never restore an old grant snapshot.
            if replacement {
                settings.grants.remove(name);
            }
            if prior.is_none_or(|old| expands(old, member)) {
                settings.suites.release(name);
                settings.disabled.insert(name.clone());
            }
            settings.unregistered.remove(name);
            settings.package_retained.remove(name);
            settings.installed.insert(name.clone(), digest.to_owned());
            settings.manifests.insert(name.clone(), m.clone());
            let enabled = !settings.disabled.contains(name);
            let info = PluginInfo {
                package_id: None,
                manifest: m.clone(),
                builtin: false,
                source: Some(PluginSource::Installed),
                execution: Some(program.kind()),
                enabled,
                status: if enabled { "ready" } else { "disabled" }.into(),
                error: None,
                grants: settings
                    .grants
                    .get(name)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                missing_grants: vec![],
            };
            draft.plugins.insert(
                name.clone(),
                Plugin {
                    info,
                    source: PluginSource::Installed,
                    program,
                },
            );
        }
        draft.config.packages.insert(id.to_owned(), record);
        draft.config.package_members()?;
        Ok(draft)
    }
}
