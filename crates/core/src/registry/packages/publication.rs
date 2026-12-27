//! The requested admission, the staged bytes and the final settings write
//! share a single reviewed registration. Never run discovery under a writer.
use super::*;

impl PackagePlan {
    fn check_persisted(&self, store: &Store) -> Outcome<()> {
        if self.home != store.home() {
            return Err(changed());
        }
        let settings: Settings = store
            .get("registry")
            .map_err(internal_error)?
            .unwrap_or_default();
        if self.settings != stamp(&settings)? {
            return Err(changed());
        }
        Ok(())
    }

    /// Call only after the manager obtains explicit execution approval. A
    /// failed discovery leaves no registry change and no new active bundle.
    pub(crate) async fn prepare(
        mut self,
        store: &Store,
        approved: &Value,
        admit: impl Fn() -> Outcome<()> + Send,
    ) -> Outcome<PreparedPackage> {
        if &self.report != approved {
            return Err(changed());
        }
        self.check_persisted(store)?;
        admit()?;
        let mut seals = Vec::new();
        if let Some(record) = self.original.clone() {
            let home = self.home.clone();
            let healthy = self.report["current_verified"] == true;
            let rollback = self.rollback;
            seals = tokio::task::spawn_blocking(move || {
                let root = archive::open_dir(&home)?;
                let mut checked = Vec::new();
                let current = record.active.read_at(&root);
                if healthy != current.is_ok() {
                    return Err(changed());
                }
                if let Ok((_, seal)) = current {
                    checked.push(seal);
                }
                if rollback {
                    checked.push(record.previous.ok_or_else(changed)?.read_at(&root)?.1);
                }
                Ok(checked)
            })
            .await
            .map_err(internal_error)??;
        }
        if let Some(candidate) = self.input.take() {
            let staged = archive::archive(&self.home, candidate, self.rollback, admit).await?;
            // Rollback has an earlier observation made before discovery.
            if !self.rollback {
                seals.push(staged);
            }
        }
        self.check_persisted(store)?;
        Ok(PreparedPackage { plan: self, seals })
    }
}

impl PreparedPackage {
    /// Recheck every byte after the activation trial, without holding a host
    /// lock. Retain the original observations, not the post-trial identities.
    pub(crate) async fn seal(self) -> Outcome<SealedPackage> {
        tokio::task::spawn_blocking(move || {
            let plan = &self.plan;
            let root = archive::open_dir(&plan.home)?;
            if let Some(old) = &plan.original
                && old.active.read_at(&root).is_ok() != plan.report["current_verified"]
            {
                return Err(changed());
            }
            if let Some(next) = plan.draft.config.packages.get(&plan.id) {
                next.active.read_at(&root)?;
            }
            for seal in &self.seals {
                seal.verify(&root)?;
            }
            Ok(SealedPackage(self))
        })
        .await
        .map_err(internal_error)?
    }
}

impl Registry {
    /// The caller has drained affected users, tried the enabled scripts on
    /// prepared.candidate(), and rechecked the manager's authority under the
    /// mutation gate. Until this single store commit, startup sees the old set.
    pub(crate) fn publish_package(
        &mut self,
        store: &Store,
        sealed: SealedPackage,
        admit: impl FnOnce() -> Outcome<()>,
    ) -> Outcome<Value> {
        let PreparedPackage { plan, seals } = sealed.0;
        if !self.revocations.same_channel(&plan.draft.revocations)
            || self.generation.checked_add(1) != Some(plan.draft.generation)
            || stamp(&self.config)? != plan.settings
        {
            return Err(changed());
        }
        plan.check_persisted(store)?;
        let previous = plan.original.as_ref().map(|r| &r.active);
        let next = plan.draft.config.packages.get(&plan.id);
        // A candidate may have taken time to initialize. In the meantime a
        // name or a retained state directory could have become unavailable.
        let rechecked = self.proposed_package(&plan.home, &plan.id, previous, next.cloned())?;
        if stamp(&rechecked.config)? != stamp(&plan.draft.config)? {
            return Err(changed());
        }
        let root = archive::open_dir(&plan.home)?;
        for seal in seals {
            seal.verify(&root)?;
        }
        admit()?;
        self.persist(store, rechecked.config)?;
        self.plugins = rechecked.plugins;
        Ok(plan.report)
    }
}
