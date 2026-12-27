//! Short publication locks with immutable, inexpensive routing snapshots.
//! Keep guarded reads for admissions that must be atomic with a commit.
//! A long plugin query instead pins the Arc and watches the withdrawal log.
use super::Registry;
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockMappedWriteGuard, RwLockReadGuard, RwLockWriteGuard};

pub(crate) struct State(RwLock<Arc<Registry>>);

impl State {
    pub fn new(registry: Registry) -> Self {
        Self(RwLock::new(Arc::new(registry)))
    }

    pub async fn read(&self) -> RwLockReadGuard<'_, Registry> {
        RwLockReadGuard::map(self.0.read().await, Arc::as_ref)
    }

    pub async fn write(&self) -> RwLockMappedWriteGuard<'_, Registry> {
        RwLockWriteGuard::map(self.0.write().await, Arc::make_mut)
    }

    pub async fn pin(&self) -> Arc<Registry> {
        self.0.read().await.clone()
    }
}
