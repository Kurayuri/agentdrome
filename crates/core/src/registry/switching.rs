//! Compare the old selection with the reviewed candidate. An application
//! override, another instance or an independent capability keeps accepting
//! calls if its selected service and mandatory dependencies are unchanged.
use super::{Registry, bad};
use crate::{
    Core, Grants,
    lifecycle::{
        Drain, ServiceKey,
        graph::{Address, Projection},
    },
};
use agentdrome_contracts::{Fault, Invoke, Outcome};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

const DRAIN_LIMIT: Duration = Duration::from_secs(10);

enum Candidate {
    Routes(Box<Registry>),
    Programs(BTreeSet<String>),
}

impl Candidate {
    fn affects(&self, old: &Registry, grants: &Grants, key: &ServiceKey) -> bool {
        match self {
            Self::Routes(next) => old.selection_changed(next, grants, key),
            Self::Programs(ids) => {
                ids.contains(&key.plugin)
                    || old.any_required(grants, key, |_, view| {
                        view.selected
                            .as_ref()
                            .is_some_and(|k| ids.contains(&k.plugin))
                    })
            }
        }
    }
}

impl Registry {
    /// Compare the same closure both while draining a candidate and when
    /// admitting a call that pinned its snapshot before a publication.
    pub(crate) fn selection_changed(
        &self,
        next: &Registry,
        grants: &Grants,
        key: &ServiceKey,
    ) -> bool {
        self.any_required(grants, key, |addr, before| {
            next.projection(grants, addr) != *before
        })
    }

    fn any_required(
        &self,
        grants: &Grants,
        key: &ServiceKey,
        differs: impl Fn(&Address, &Projection) -> bool,
    ) -> bool {
        let mut stack = vec![key.address()];
        let mut visited = BTreeSet::new();
        while let Some(addr) = stack.pop() {
            if !visited.insert(addr.clone()) {
                continue;
            }
            if visited.len() > 4096 {
                return true;
            }
            let view = self.projection(grants, &addr);
            if differs(&addr, &view) {
                return true;
            }
            stack.extend(view.dependencies);
        }
        false
    }
}

impl Core {
    async fn drain_candidate(
        &self,
        old: Arc<Registry>,
        candidate: Candidate,
    ) -> Outcome<Drain<'_>> {
        let epoch = old.generation;
        let grants = self.grants.clone();
        let drain = self
            .lifecycle
            .start_drain(epoch, move |key| candidate.affects(&old, &grants, key))?;
        drain.wait(epoch, DRAIN_LIMIT).await?;
        Ok(drain)
    }

    pub(super) async fn drain_program(&self, old: Arc<Registry>, id: &str) -> Outcome<Drain<'_>> {
        self.drain_programs(old, BTreeSet::from([id.into()])).await
    }

    pub(crate) async fn drain_programs(
        &self,
        old: Arc<Registry>,
        ids: BTreeSet<String>,
    ) -> Outcome<Drain<'_>> {
        self.drain_candidate(old, Candidate::Programs(ids)).await
    }

    /// Acquire before the writer gate. A concurrent change invalidates this
    /// preview, including a disable followed by an immediate re-enable.
    pub(crate) async fn drain_selection(
        &self,
        request: &Invoke,
        epoch: u64,
    ) -> Outcome<Option<Drain<'_>>> {
        if !matches!(
            request.capability.as_str(),
            "plugin.bind" | "plugin.unbind" | "plugin.upgrade" | "plugin.rollback"
        ) {
            return Ok(None);
        }
        let old = self.registry.pin().await;
        if old.generation != epoch {
            return Err(Fault::new(
                "conflict",
                "Plugin selection changed. Review again.",
            ));
        }
        let candidate = match request.capability.as_str() {
            "plugin.bind" | "plugin.unbind" => {
                let draft = old.route_candidate(request, self.checker(request).is_some())?;
                if draft.config.bindings == old.config.bindings
                    && draft.config.disabled == old.config.disabled
                {
                    return Ok(None);
                }
                Candidate::Routes(Box::new(draft))
            }
            _ => {
                let id = request.input["id"]
                    .as_str()
                    .ok_or_else(|| bad("Missing plugin ID"))?;
                old.plugin(id)?;
                Candidate::Programs(BTreeSet::from([id.into()]))
            }
        };
        self.drain_candidate(old, candidate).await.map(Some)
    }
}

#[cfg(all(test, unix))]
mod tests;
