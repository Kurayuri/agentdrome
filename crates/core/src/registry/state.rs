//! Immutable routing snapshots. All writers converge on one publication
//! boundary, including changes made outside the command-line management path.
use super::Registry;
use crate::{Grants, lifecycle::Lifecycle};
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

pub(crate) struct State {
    snapshot: RwLock<Arc<Registry>>,
    lifecycle: Lifecycle,
    grants: Grants,
}

impl State {
    pub fn new(registry: Registry, lifecycle: Lifecycle, grants: Grants) -> Self {
        Self {
            snapshot: RwLock::new(Arc::new(registry)),
            lifecycle,
            grants,
        }
    }

    pub async fn read(&self) -> RwLockReadGuard<'_, Registry> {
        RwLockReadGuard::map(self.snapshot.read().await, Arc::as_ref)
    }

    pub async fn write(&self) -> Publication<'_> {
        let current = self.snapshot.write().await;
        Publication {
            old: current.clone(),
            current,
            state: self,
        }
    }

    pub async fn pin(&self) -> Arc<Registry> {
        self.snapshot.read().await.clone()
    }
}

pub(crate) struct Publication<'a> {
    old: Arc<Registry>,
    current: RwLockWriteGuard<'a, Arc<Registry>>,
    state: &'a State,
}

impl Deref for Publication<'_> {
    type Target = Registry;
    fn deref(&self) -> &Registry {
        &self.current
    }
}

impl DerefMut for Publication<'_> {
    fn deref_mut(&mut self) -> &mut Registry {
        Arc::make_mut(&mut self.current)
    }
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        // Failed candidates and previews do not advance the persistent
        // settings generation. Do not advertise them to any consumer.
        if self.current.generation != self.old.generation {
            self.state
                .lifecycle
                .reconcile(&self.old, &self.current, &self.state.grants);
        }
    }
}
