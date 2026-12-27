//! Host-side resources owned by one activated service. The graph supplies the
//! generation and dependency order. A transient invocation owns no resources
//! here, and a Cordis worker owns its own fibers, timers and effects.
mod cleanup;
#[cfg(test)]
mod tests;

use super::ServiceKey;
use agentdrome_contracts::{Fault, Outcome, valid_id};
pub use cleanup::Cleanup;
use cleanup::Release;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{runtime::Handle, sync::oneshot};

const MAX_RESOURCES: usize = 256;

fn stale() -> Fault {
    Fault::new("conflict", "Service activation is no longer current")
}

fn duplicate() -> Fault {
    Fault::new("conflict", "Service resource is already registered")
}

fn runtime() -> Outcome<Handle> {
    Handle::try_current()
        .map_err(|_| Fault::new("unavailable", "Async service runtime unavailable"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Subscription,
    Task,
    Release,
}

struct Entry {
    kind: Kind,
    name: String,
    live: Arc<AtomicBool>,
    release: Release,
}

struct Scope {
    key: ServiceKey,
    generation: u64,
    live: AtomicBool,
}

struct Slot {
    scope: Arc<Scope>,
    entries: Vec<Entry>,
}

impl Slot {
    fn close(self) -> Cleanup {
        Cleanup::new(
            self.entries
                .into_iter()
                .map(|entry| entry.release)
                .collect(),
        )
    }
}

#[derive(Default)]
struct Registry {
    slots: Mutex<BTreeMap<ServiceKey, Slot>>,
}

impl Drop for Registry {
    fn drop(&mut self) {
        let slots = std::mem::take(self.slots.get_mut().unwrap());
        // No owner remains. Make every handle inactive before any release.
        for slot in slots.values() {
            slot.scope.live.store(false, Ordering::Release);
        }
        for slot in slots.into_values() {
            drop(slot.close());
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Resources(Arc<Registry>);

/// Weak ownership lets a task capture its scope without keeping the host alive.
#[derive(Clone)]
pub struct Registration {
    registry: Weak<Registry>,
    scope: Arc<Scope>,
}

#[derive(Clone)]
pub struct Token {
    registration: Registration,
    live: Arc<AtomicBool>,
}

impl Resources {
    pub fn activate(&self, key: &ServiceKey, generation: u64) -> Outcome<Registration> {
        let mut slots = self.0.slots.lock().unwrap();
        if slots.contains_key(key) {
            return Err(duplicate());
        }
        let scope = Arc::new(Scope {
            key: key.clone(),
            generation,
            live: AtomicBool::new(true),
        });
        slots.insert(
            key.clone(),
            Slot {
                scope: scope.clone(),
                entries: Vec::new(),
            },
        );
        Ok(Registration {
            registry: Arc::downgrade(&self.0),
            scope,
        })
    }

    pub fn get(&self, key: &ServiceKey, generation: u64) -> Option<Registration> {
        let slots = self.0.slots.lock().unwrap();
        let scope = &slots.get(key)?.scope;
        (scope.generation == generation).then(|| Registration {
            registry: Arc::downgrade(&self.0),
            scope: scope.clone(),
        })
    }

    /// Withdraw synchronously. Await the returned work outside the graph
    /// mutation lock before starting effects in a replacement activation.
    pub fn retire(&self, key: &ServiceKey, generation: u64) -> Cleanup {
        let slot = {
            let mut slots = self.0.slots.lock().unwrap();
            let Some(slot) = slots.get(key).filter(|s| s.scope.generation == generation) else {
                return Cleanup::default();
            };
            slot.scope.live.store(false, Ordering::Release);
            slots.remove(key).expect("retiring a live activation")
        };
        slot.close()
    }
}

impl Registration {
    pub fn active(&self) -> bool {
        self.scope.live.load(Ordering::Acquire) && self.registry.strong_count() != 0
    }

    fn insert(&self, name: &str, kind: Kind, release: Release) -> Outcome<Token> {
        if !valid_id(name) {
            return Err(Fault::new(
                "invalid_request",
                "Invalid service resource name",
            ));
        }
        let registry = self.registry.upgrade().ok_or_else(stale)?;
        let live = Arc::new(AtomicBool::new(true));
        // In particular, a rejected user closure may implement reentrant Drop.
        // Construct it before the guard, never overwrite an existing entry.
        let entry = Entry {
            kind,
            name: name.to_owned(),
            live: live.clone(),
            release,
        };
        {
            let mut slots = registry.slots.lock().unwrap();
            let slot = slots
                .get_mut(&self.scope.key)
                .filter(|slot| Arc::ptr_eq(&slot.scope, &self.scope))
                .ok_or_else(stale)?;
            if slot
                .entries
                .iter()
                .any(|e| e.kind == kind && e.name == name)
            {
                return Err(duplicate());
            }
            if slot.entries.len() >= MAX_RESOURCES {
                return Err(Fault::new("busy", "Service resource limit reached"));
            }
            slot.entries.push(entry);
        }
        Ok(Token {
            registration: self.clone(),
            live,
        })
    }

    /// Reserve a host notification source before enabling delivery. Release
    /// closures must own the concrete old subscription, never look it up by name.
    pub fn subscription(
        &self,
        name: &str,
        release: impl FnOnce() -> Outcome<()> + Send + 'static,
    ) -> Outcome<Token> {
        self.insert(name, Kind::Subscription, Release::Sync(Box::new(release)))
    }

    pub fn release(
        &self,
        name: &str,
        release: impl FnOnce() -> Outcome<()> + Send + 'static,
    ) -> Outcome<Token> {
        self.insert(name, Kind::Release, Release::Sync(Box::new(release)))
    }

    pub fn release_async<F, Fut>(&self, name: &str, release: F) -> Outcome<Token>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Outcome<()>> + Send + 'static,
    {
        let action = Release::Async(runtime()?, Box::new(move || Box::pin(release())));
        self.insert(name, Kind::Release, action)
    }

    /// Do not poll user work until admission succeeds. A registration racing
    /// retirement must not leave a detached task running on a closed scope.
    pub fn task(
        &self,
        name: &str,
        work: impl Future<Output = Outcome<()>> + Send + 'static,
    ) -> Outcome<Token> {
        let handle = runtime()?;
        let (start, armed) = oneshot::channel::<Token>();
        let task = handle.spawn(async move {
            if let Ok(token) = armed.await
                && token.active()
            {
                return work.await;
            }
            Ok(())
        });
        let token = self.insert(name, Kind::Task, Release::Task(handle, task))?;
        let _ = start.send(token.clone());
        Ok(token)
    }
}

impl Token {
    pub fn active(&self) -> bool {
        self.live.load(Ordering::Acquire) && self.registration.active()
    }

    /// Unsubscribe only this exact registration. The same name may already
    /// have been registered again, even within the same activation.
    pub fn retire(&self) -> Cleanup {
        let Some(registry) = self.registration.registry.upgrade() else {
            return Cleanup::default();
        };
        let entry = {
            let mut slots = registry.slots.lock().unwrap();
            let scope = &self.registration.scope;
            let Some(slot) = slots
                .get_mut(&scope.key)
                .filter(|s| Arc::ptr_eq(&s.scope, scope))
            else {
                return Cleanup::default();
            };
            let Some(index) = slot
                .entries
                .iter()
                .position(|e| Arc::ptr_eq(&e.live, &self.live))
            else {
                return Cleanup::default();
            };
            self.live.store(false, Ordering::Release);
            slot.entries.remove(index)
        };
        Cleanup::new(vec![entry.release])
    }
}
