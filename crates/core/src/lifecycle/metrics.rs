//! Per-host counters. Each executor entry (including a dependency) owns one
//! attempt. Preview and apply are separate attempts. Never retain a request,
//! scope, response, or free-form error from a plugin.
mod failure;
#[cfg(test)]
mod tests;

use self::failure::Failure;
use crate::registry::{Lease, Plugin};
use agentdrome_contracts::{ExecutionKind, Outcome, valid_id};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Instant,
};

// Never evict a live call or charge it to a new program. Beyond this limit
// continue counting in the runtime totals and report the missing detail.
const MAX_ROWS: usize = 512;

#[derive(Clone, Default)]
pub(crate) struct Metrics(Arc<Mutex<State>>);

#[derive(Clone, Default)]
struct State {
    builtin: Runtime,
    process_v1: Runtime,
    cordis: Runtime,
    omitted_calls: u64,
    omitted_restarts: u64,
}

#[derive(Clone, Default)]
struct Runtime {
    total: Counts,
    plugins: BTreeMap<String, Counts>,
}

#[derive(Clone, Default)]
struct Counts {
    calls: u64,
    active: u64,
    succeeded: u64,
    failed: u64,
    elapsed_ns: u128,
    restarts: u64,
    errors: [u64; Failure::ALL.len()],
    last_error: Option<Failure>,
}

impl Counts {
    fn start(&mut self) {
        self.calls += 1;
        self.active += 1;
    }

    fn finish(&mut self, elapsed_ns: u128, error: Option<Failure>) {
        self.active -= 1;
        self.elapsed_ns += elapsed_ns;
        if let Some(error) = error {
            self.failed += 1;
            self.last_error = Some(error);
            self.errors[error as usize] += 1;
        } else {
            self.succeeded += 1;
        }
    }

    fn row(&self, runtime: ExecutionKind, plugin: Option<&str>) -> Value {
        let completed = self.succeeded + self.failed;
        let average_ns = self.elapsed_ns.checked_div(completed.into()).unwrap_or(0);
        let average_us = u64::try_from(average_ns / 1_000).unwrap_or(u64::MAX);
        let errors = Failure::ALL.map(|error| (error, self.errors[error as usize]));
        json!({
            "runtime":runtime, "plugin":plugin, "calls":self.calls,
            "active":self.active, "succeeded":self.succeeded, "failed":self.failed,
            "restarts":self.restarts, "average_us":average_us,
            "errors": BTreeMap::from(errors), "last_error":self.last_error,
        })
    }
}

impl State {
    // Runtime and plugin counters change under a single short lock. No plugin
    // code, lease checks or serialization may run while that lock is held.
    fn update(&mut self, id: &str, kind: ExecutionKind, change: impl Fn(&mut Counts)) -> bool {
        let room =
            self.builtin.plugins.len() + self.process_v1.plugins.len() + self.cordis.plugins.len()
                < MAX_ROWS;
        let runtime = match kind {
            ExecutionKind::Builtin => &mut self.builtin,
            ExecutionKind::ProcessV1 => &mut self.process_v1,
            ExecutionKind::Cordis => &mut self.cordis,
        };
        change(&mut runtime.total);
        if let Some(row) = runtime.plugins.get_mut(id) {
            change(row);
        } else if room && valid_id(id) {
            let mut row = Counts::default();
            change(&mut row);
            runtime.plugins.insert(id.to_owned(), row);
        } else {
            return false;
        }
        true
    }

    fn snapshot(self) -> Value {
        let mut runtimes = Vec::new();
        let mut plugins = Vec::new();
        for (kind, runtime) in [
            (ExecutionKind::Builtin, self.builtin),
            (ExecutionKind::ProcessV1, self.process_v1),
            (ExecutionKind::Cordis, self.cordis),
        ] {
            runtimes.push(runtime.total.row(kind, None));
            for (id, counts) in runtime.plugins {
                plugins.push(counts.row(kind, Some(&id)));
            }
        }
        json!({
            "runtimes":runtimes, "plugins":plugins,
            "omitted_calls":self.omitted_calls, "omitted_restarts":self.omitted_restarts,
        })
    }
}

struct Attempt<'a> {
    metrics: &'a Metrics,
    plugin: &'a str,
    kind: ExecutionKind,
    started: Instant,
    error: Option<Failure>,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed().as_nanos();
        self.metrics
            .0
            .lock()
            .unwrap()
            .update(self.plugin, self.kind, |row| {
                row.finish(elapsed, self.error)
            });
    }
}

impl Metrics {
    fn start<'a>(&'a self, plugin: &'a str, kind: ExecutionKind) -> Attempt<'a> {
        let mut state = self.0.lock().unwrap();
        if !state.update(plugin, kind, Counts::start) {
            state.omitted_calls += 1;
        }
        Attempt {
            metrics: self,
            plugin,
            kind,
            started: Instant::now(),
            error: Some(Failure::Dropped),
        }
    }

    pub(crate) async fn measure<T>(
        &self,
        plugin: &Plugin,
        lease: Lease,
        work: impl Future<Output = Outcome<T>>,
    ) -> Outcome<T> {
        let mut attempt = self.start(plugin.id(), plugin.execution_kind());
        let result = work.await;
        attempt.error = result
            .as_ref()
            .err()
            .map(|fault| Failure::classify(fault, &lease));
        result
    }

    pub(crate) fn restart(&self, plugin: &str, kind: ExecutionKind) {
        let mut state = self.0.lock().unwrap();
        if !state.update(plugin, kind, |row| row.restarts += 1) {
            state.omitted_restarts += 1;
        }
    }

    pub(crate) fn snapshot(&self) -> Value {
        let state = self.0.lock().unwrap().clone();
        state.snapshot()
    }
}
