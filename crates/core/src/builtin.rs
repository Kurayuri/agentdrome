//! Trusted, bounded computations linked into the distribution. The host
//! still selects, authorizes and validates the service before invocation.
//! There is deliberately no context, callback, storage or stream handle.
mod bounds;
#[cfg(test)]
mod tests;

use agentdrome_contracts::{Call, Fault, Outcome, Phase};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    panic::catch_unwind,
    sync::{Arc, Mutex},
};
use tokio::{sync::Semaphore, task::JoinSet};

pub type Handler = fn(&Call) -> Outcome<Value>;

const CONCURRENCY: usize = 4;

#[derive(Clone)]
pub(crate) struct Builtin {
    handler: Handler,
    slots: Arc<Semaphore>,
    failed: Arc<Mutex<BTreeSet<String>>>,
}

fn failed() -> Fault {
    Fault::new(
        "plugin_unavailable",
        "Builtin capability failed. Disable and re-enable its plugin before using it again.",
    )
}

impl Builtin {
    pub(crate) fn new(handler: Handler) -> Self {
        Self {
            handler,
            slots: Arc::new(Semaphore::new(CONCURRENCY)),
            failed: Arc::default(),
        }
    }

    /// Publish only on an explicit disabled-to-enabled transition. Older
    /// snapshots retain their own failures and still consume shared capacity.
    pub(crate) fn reenabled(&self) -> Self {
        Self {
            failed: Arc::default(),
            ..self.clone()
        }
    }

    pub(crate) fn check(&self, capability: &str) -> Outcome<()> {
        if cfg!(panic = "abort") {
            return Err(Fault::new(
                "plugin_unavailable",
                "Builtin handlers require a host compiled with panic unwinding",
            ));
        }
        if self.failed.lock().unwrap().contains(capability) {
            return Err(failed());
        }
        Ok(())
    }

    pub(crate) async fn invoke(&self, call: &Call) -> Outcome<Value> {
        if call.phase != Phase::Query || call.preview.is_some() {
            return Err(Fault::new(
                "forbidden",
                "Builtin handlers only accept queries",
            ));
        }
        self.check(&call.capability)?;
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Fault::new("busy", "Builtin computation limit reached"))?;
        // Bound the original before making the owned copy a blocking task needs.
        bounds::input(call)?;
        let owned = call.clone();
        let worker = self.clone();
        // Dropping the set cancels work that has not started. A deadline or
        // withdrawal cannot forcibly stop Rust code already running. Keep the
        // slot, and record any panic in the worker even if the caller has gone.
        let mut jobs = JoinSet::new();
        jobs.spawn_blocking(move || {
            let _slot = slot;
            worker.run(&owned)
        });
        let Some(Ok(result)) = jobs.join_next().await else {
            return Err(Fault::new(
                "plugin_unavailable",
                "Builtin worker unavailable",
            ));
        };
        self.check(&call.capability)?;
        result
    }

    fn run(&self, call: &Call) -> Outcome<Value> {
        self.check(&call.capability)?;
        match catch_unwind(|| (self.handler)(call)) {
            Ok(result) => {
                bounds::output(&result)?;
                result
            }
            Err(_) => {
                self.failed.lock().unwrap().insert(call.capability.clone());
                Err(failed())
            }
        }
    }
}
