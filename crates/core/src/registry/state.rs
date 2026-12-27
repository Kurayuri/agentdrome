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
    #[cfg(target_os = "linux")]
    changes: tokio::sync::watch::Sender<u64>,
}

impl State {
    pub fn new(registry: Registry, lifecycle: Lifecycle, grants: Grants) -> Self {
        Self {
            #[cfg(target_os = "linux")]
            changes: tokio::sync::watch::channel(registry.generation).0,
            snapshot: RwLock::new(Arc::new(registry)),
            lifecycle,
            grants,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn refresh_scripts(&self) {
        self.changes.send_modify(|_| {});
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
            #[cfg(target_os = "linux")]
            self.state.changes.send_replace(self.current.generation);
        }
    }
}
