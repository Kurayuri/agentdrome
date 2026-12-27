//! Dependency declarations are fixed for the lifetime of a mount. A name in
//! the ready set is not itself a grant to make a callback.
use super::{CordisScope, bridge::busy, service::stale, unavailable};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Mutex,
};
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CordisActivation {
    /// Exactly one entry per handler, including an empty list for independent
    /// handlers. Dependency order must match the plugin's static declaration.
    pub inject: BTreeMap<String, Vec<String>>,
    /// The host's current authorized, ready services for this scope.
    pub services: Vec<String>,
    pub revision: u64,
}

fn invalid() -> Fault {
    Fault::new("invalid_request", "Invalid Cordis service declaration")
}

fn forbidden() -> Fault {
    Fault::new(
        "forbidden",
        "Cordis service outside the current authorization",
    )
}

fn validate(names: &[String]) -> Outcome<()> {
    let mut seen = HashSet::new();
    if names.len() > 256
        || !names
            .iter()
            .all(|id| valid_id(id) && !id.starts_with("plugin.") && seen.insert(id))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) struct State {
    pub revision: u64,
    pub ready: Vec<String>,
    // Earliest revision of uninterrupted availability for each name. A
    // withdraw/regrant pair cannot revive an old call even if its watch
    // receiver sees only the second change.
    since: BTreeMap<String, u64>,
    changing: bool,
}

impl State {
    fn resolve(
        scope: &CordisScope,
        inject: &BTreeMap<String, Vec<String>>,
        revision: u64,
        services: &[String],
        previous: Option<&Self>,
    ) -> Outcome<Self> {
        validate(services)?;
        let since: BTreeMap<_, _> = services
            .iter()
            .map(|name| {
                let start = previous
                    .and_then(|s| s.since.get(name))
                    .copied()
                    .unwrap_or(revision);
                (name.clone(), start)
            })
            .collect();
        let ready = scope
            .capabilities
            .iter()
            .filter(|id| inject[*id].iter().all(|name| since.contains_key(name)))
            .cloned()
            .collect();
        Ok(Self {
            revision,
            ready,
            since,
            changing: previous.is_some(),
        })
    }

    fn issued(&self, name: &str, revision: u64) -> bool {
        self.since.get(name).is_some_and(|start| *start <= revision)
    }

    pub fn receipt(&self, expected: &mut Value) {
        expected["revision"] = json!(self.revision.to_string());
        expected["ready"] = json!(self.ready);
    }
}

pub(super) struct Bindings {
    inject: BTreeMap<String, Vec<String>>,
    current: watch::Sender<State>,
}

impl Bindings {
    pub fn current_revision(&self) -> Outcome<u64> {
        let state = self.current.borrow();
        if state.changing {
            return Err(busy());
        }
        Ok(state.revision)
    }

    pub fn new(scope: &CordisScope, activation: CordisActivation) -> Outcome<Self> {
        let CordisActivation {
            inject,
            services,
            revision,
        } = activation;
        if scope.capabilities.len() != inject.len() {
            return Err(invalid());
        }
        for id in &scope.capabilities {
            validate(inject.get(id).ok_or_else(invalid)?)?;
        }
        super::bridge::lifecycle_size(&inject)?;
        let state = State::resolve(scope, &inject, revision, &services, None)?;
        Ok(Self {
            inject,
            current: watch::Sender::new(state),
        })
    }

    pub fn describe(&self, params: &mut Value, expected: &mut Value) {
        let state = self.current.borrow();
        params["inject"] = json!(self.inject);
        params["services"] = json!(state.since.keys().collect::<Vec<_>>());
        params["revision"] = json!(state.revision.to_string());
        state.receipt(expected);
    }

    pub fn ready(&self) -> Outcome<Vec<String>> {
        let state = self.current.borrow();
        if state.changing {
            return Err(busy());
        }
        Ok(state.ready.clone())
    }

    pub fn prepare(
        &self,
        scope: &CordisScope,
        revision: u64,
        services: &[String],
    ) -> Outcome<(u64, State)> {
        let current = self.current.borrow();
        if current.changing {
            return Err(busy());
        }
        if revision <= current.revision {
            return Err(stale());
        }
        Ok((
            current.revision,
            State::resolve(scope, &self.inject, revision, services, Some(&current))?,
        ))
    }

    // Called only after acquiring the bridge's lifecycle lane. A concurrent
    // change may have won while we were waiting for admission.
    pub fn withdraw(&self, original: u64, next: State) -> Outcome<()> {
        if !self.current.send_if_modified(|current| {
            if current.changing || current.revision != original {
                return false;
            }
            *current = next;
            true
        }) {
            return Err(stale());
        }
        Ok(())
    }

    pub fn publish(&self) {
        self.current.send_modify(|state| state.changing = false);
    }

    pub fn admit(&self, capability: &str, services: &[String]) -> Outcome<Access> {
        let current = self.current.subscribe();
        let revision = {
            let state = current.borrow();
            if state.changing {
                return Err(busy());
            }
            if !state.ready.iter().any(|name| name == capability)
                || !services.iter().all(|id| state.since.contains_key(id))
                || !self.inject[capability]
                    .iter()
                    .all(|id| services.contains(id))
            {
                return Err(forbidden());
            }
            state.revision
        };
        Ok(Access {
            revision,
            current,
            used: Mutex::new(self.inject[capability].iter().cloned().collect()),
        })
    }
}

pub(super) struct Access {
    pub revision: u64,
    current: watch::Receiver<State>,
    used: Mutex<HashSet<String>>,
}

impl Access {
    /// Required services start in `used`. Optional proxies enter it only on
    /// first use. Their withdrawal must not cancel independent handlers.
    pub fn claim(&self, name: &str) -> Outcome<()> {
        let state = self.current.borrow();
        if !state.issued(name, self.revision) {
            return Err(forbidden());
        }
        self.used
            .lock()
            .map_err(|_| unavailable())?
            .insert(name.to_owned());
        Ok(())
    }

    // Keep the read guard only over the synchronous handoff, never an await.
    pub fn publish<T>(&self, send: impl FnOnce() -> T) -> Outcome<T> {
        let state = self.current.borrow();
        if self
            .used
            .lock()
            .map_err(|_| unavailable())?
            .iter()
            .all(|name| state.issued(name, self.revision))
        {
            Ok(send())
        } else {
            Err(forbidden())
        }
    }

    pub async fn revoked(&self) {
        let mut changes = self.current.clone();
        while self.publish(|| ()).is_ok() && changes.changed().await.is_ok() {}
    }
}
