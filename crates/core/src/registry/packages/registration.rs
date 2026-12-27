//! The rollback copy must stay recoverable even if the current version has
//! removed a component. Protect its ID and executable separately from the
//! active single-file lookup. Two legacy installations keep their old rules.
use super::*;

type Owner<'a> = (&'a str, &'a str);

#[derive(Default)]
struct Claims<'a> {
    names: BTreeMap<String, Owner<'a>>,
    entries: BTreeMap<&'a str, Owner<'a>>,
}

impl<'a> Claims<'a> {
    fn name(&mut self, owner: Owner<'a>) -> Outcome<()> {
        if self
            .names
            .insert(owner.1.to_ascii_lowercase(), owner)
            .is_some_and(|prior| prior != owner)
        {
            return Err(bad("Duplicate package component identifier"));
        }
        Ok(())
    }

    fn release(&mut self, id: &'a str, release: &'a Release) -> Outcome<()> {
        if release.manifest.id != id || !hash(&release.sha256) {
            return Err(bad("Invalid directory package registration"));
        }
        release.manifest.check_registration()?;
        for component in &release.manifest.components {
            let owner = (id, component.manifest.id.as_str());
            self.name(owner)?;
            let hash = release.digest(component)?;
            if self
                .entries
                .insert(hash, owner)
                .is_some_and(|prior| prior != owner)
            {
                return Err(bad("Duplicate package component digest"));
            }
        }
        Ok(())
    }

    fn standalone(&self, id: &str, digest: &str) -> Outcome<()> {
        if self.names.contains_key(&id.to_ascii_lowercase()) || self.entries.contains_key(digest) {
            return Err(bad(
                "Program or retained state belongs to a directory package",
            ));
        }
        Ok(())
    }
}

impl Record {
    fn releases(&self) -> impl Iterator<Item = &Release> {
        std::iter::once(&self.active).chain(&self.previous)
    }
}

impl Settings {
    fn check_retained(&self) -> Outcome<()> {
        if self.package_retained.iter().any(|(id, owner)| {
            !valid_id(id)
                || !valid_id(owner)
                || !self.unregistered.contains(id)
                || self.installed.contains_key(id)
        }) {
            return Err(bad("Invalid package state reservation"));
        }
        Ok(())
    }

    pub(in crate::registry) fn prune_retained(&mut self, store: &Store) -> Outcome<bool> {
        self.check_retained()?;
        let count = self.package_retained.len();
        self.package_retained
            .retain(|id, _| membership::retained(store.home(), id));
        Ok(self.package_retained.len() != count)
    }

    pub(in crate::registry) fn package_reserved(&self, id: &str) -> bool {
        self.package_retained
            .keys()
            .any(|key| key.eq_ignore_ascii_case(id))
            || self.packages.values().flat_map(Record::releases).any(|r| {
                r.manifest
                    .components
                    .iter()
                    .any(|c| c.manifest.id.eq_ignore_ascii_case(id))
            })
    }

    /// The single-file index records entry digests, never a package digest.
    /// Check its correspondence before selecting an execution backend, even
    /// when an archive cannot be read and will have to be quarantined.
    pub(in crate::registry) fn package_members(&self) -> Outcome<BTreeSet<String>> {
        self.check_retained()?;
        let mut claims = Claims::default();
        for (id, owner) in &self.package_retained {
            claims.name((owner, id))?;
        }
        let mut packages = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for (id, record) in &self.packages {
            if !packages.insert(id.to_ascii_lowercase())
                || record.previous.as_ref().is_some_and(|p| {
                    p.sha256 == record.active.sha256
                        || p.manifest.version == record.active.manifest.version
                })
            {
                return Err(bad("Inconsistent package release history"));
            }
            for release in record.releases() {
                claims.release(id, release)?;
            }
            for member in &record.active.manifest.components {
                let name = &member.manifest.id;
                if !ids.insert(name.clone())
                    || self.installed.get(name).map(String::as_str)
                        != Some(record.active.digest(member)?)
                    || self.manifests.get(name) != Some(&member.manifest)
                    || self.grants.get(name).is_some_and(|grants| {
                        grants.iter().any(|g| !member.manifest.requires.contains(g))
                    })
                    || self.unregistered.contains(name)
                {
                    return Err(bad("Inconsistent directory package membership"));
                }
            }
        }
        for (id, digest) in &self.installed {
            if !ids.contains(id) {
                claims.standalone(id, digest)?;
            }
        }
        for (id, prior) in &self.previous {
            claims.standalone(id, &prior.hash)?;
        }
        Ok(ids)
    }
}

impl Registry {
    pub(crate) fn ensure_standalone_plugin(&self, id: &str) -> Outcome<()> {
        if self.config.package_reserved(id) {
            return Err(bad("Use the directory package to manage this component"));
        }
        Ok(())
    }

    pub(crate) fn ensure_standalone_program(&self, id: &str, digest: &str) -> Outcome<()> {
        self.ensure_standalone_plugin(id)?;
        for release in self.config.packages.values().flat_map(Record::releases) {
            for member in &release.manifest.components {
                if release.digest(member)? == digest {
                    return Err(bad("Program belongs to a directory package"));
                }
            }
        }
        Ok(())
    }
}
