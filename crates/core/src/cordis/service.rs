//! Serialize lifecycle changes within a plugin, independently of other
//! plugins. Calls share the process but hold only their own activation gate.
mod events;
mod invoke;
mod reconcile;
pub use events::{CordisSubscription, CordisTopic};

use super::{
    Bindings, CordisPlugin, CordisScope,
    bridge::{Bridge, protocol, receipt_size},
    deadline,
    runtime::Runtime,
    unavailable,
};
use agentdrome_contracts::{Fault, Outcome};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{Mutex, RwLock, watch},
    time::timeout,
};

const START: Duration = Duration::from_secs(5);
const DISPOSE: Duration = Duration::from_secs(2);
type Completion = watch::Receiver<Option<Outcome<()>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Cli,
    Service,
    Events,
}

impl CordisScope {
    fn key(&self) -> (String, String) {
        (self.app.clone(), self.instance.clone())
    }

    fn address(&self) -> Value {
        json!({"app":self.app,"instance":self.instance,"generation":self.generation.to_string()})
    }
}

pub(super) fn check_capability(scope: &CordisScope, capability: &str) -> Outcome<()> {
    if !scope.capabilities.iter().any(|c| c == capability) {
        return Err(Fault::new(
            "forbidden",
            "Capability outside the mounted scope",
        ));
    }
    Ok(())
}

pub(super) fn stale() -> Fault {
    Fault::new(
        "cordis_stale_generation",
        "Cordis activation is no longer current",
    )
}

struct Activation {
    plugin: CordisPlugin,
    scope: CordisScope,
    bindings: Option<Bindings>,
    events: Option<events::Subscriptions>,
    gate: RwLock<()>,
    draining: AtomicBool,
    bridge: Arc<Bridge>,
    disposal: OnceLock<Completion>,
}

struct Worker {
    plugin: CordisPlugin,
    mode: Mode,
    bridge: Arc<Bridge>,
    active: HashMap<(String, String), Arc<Activation>>,
}

impl Worker {
    async fn start(runtime: &Runtime, plugin: &CordisPlugin, mode: Mode) -> Outcome<Self> {
        let (command, snapshot) = runtime.prepare(plugin).await?;
        let bridge = Arc::new(Bridge::start(command, snapshot)?);
        let run = if mode == Mode::Cli { "cli" } else { "service" };
        let mut hello = json!({"plugin":plugin.id, "sha256":plugin.sha256, "protocol":1, "mode":run,
                "features":["call", "cancel"]});
        if mode == Mode::Events {
            hello["features"] = json!(["call", "cancel", "events"]);
        }
        let reply = bridge.request("hello", hello.clone(), START).await;
        hello["node_major"] = json!(24);
        hello["cordis"] = json!(super::CordisSupervisor::VERSION);
        if reply.as_ref().ok() != Some(&hello) {
            bridge.abort();
            let _ = bridge.close().await;
            return Err(reply.err().unwrap_or_else(protocol));
        }
        Ok(Self {
            plugin: plugin.clone(),
            mode,
            bridge,
            active: HashMap::new(),
        })
    }

    async fn ready(&self, scope: &CordisScope, bindings: Option<&Bindings>) -> Outcome<()> {
        let mut mount = scope.address();
        mount["capabilities"] = json!(scope.capabilities);
        mount["entry"] = json!(self.bridge.entry);
        let mut expected = scope.address();
        expected["capabilities"] = json!(scope.capabilities);
        expected["status"] = json!("ready");
        expected["plugin"] = json!(self.plugin.id);
        expected["sha256"] = json!(self.plugin.sha256);
        if let Some(bindings) = bindings {
            bindings.describe(&mut mount, &mut expected);
        }
        receipt_size(&expected)?;
        let reply = self.bridge.request("mount", mount, START).await?;
        if reply != expected {
            self.bridge.abort();
            return Err(protocol());
        }
        Ok(())
    }

    async fn dispose(bridge: &Bridge, activation: &Activation) -> Outcome<()> {
        let _drained = timeout(DISPOSE, activation.gate.write())
            .await
            .map_err(|_| deadline())?;
        if let Some(events) = &activation.events {
            events.drain().await?;
        }
        let mut expected = activation.scope.address();
        let reply = bridge.request("unmount", expected.clone(), DISPOSE).await?;
        expected["status"] = json!("disposed");
        expected["plugin"] = json!(activation.plugin.id);
        if reply != expected {
            return Err(protocol());
        }
        Ok(())
    }
}

pub(super) struct Slot {
    state: Mutex<Option<Worker>>,
    closed: AtomicBool,
    shutdown: OnceLock<Completion>,
    executor: Handle,
}

impl Slot {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(None),
            closed: AtomicBool::new(false),
            shutdown: OnceLock::new(),
            executor: Handle::current(),
        }
    }

    pub async fn mount(
        self: Arc<Self>,
        runtime: &Runtime,
        plugin: &CordisPlugin,
        scope: CordisScope,
        mode: Mode,
        bindings: Option<Bindings>,
    ) -> Outcome<CordisService> {
        let mut state = self.state.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let worker = match state.as_mut() {
            Some(worker) => worker,
            None => state.insert(Worker::start(runtime, plugin, mode).await?),
        };
        if worker.plugin != *plugin
            || worker.active.contains_key(&scope.key())
            || worker.mode != mode
        {
            return Err(stale());
        }
        if let Err(error) = worker.ready(&scope, bindings.as_ref()).await {
            if worker.active.is_empty() || error.code == "cordis_cleanup_failed" {
                let _ = worker.bridge.close().await;
                *state = None;
            }
            return Err(error);
        }
        let activation = Arc::new(Activation {
            plugin: plugin.clone(),
            scope,
            bindings,
            events: (mode == Mode::Events).then(events::Subscriptions::default),
            gate: RwLock::new(()),
            draining: AtomicBool::new(false),
            bridge: worker.bridge.clone(),
            disposal: OnceLock::new(),
        });
        worker
            .active
            .insert(activation.scope.key(), activation.clone());
        drop(state);
        Ok(CordisService {
            slot: self,
            activation,
        })
    }

    // Exactly one task owns a mounted scope's drain, unmount acknowledgement
    // and (if needed) process retirement. Waiters can leave at any point.
    fn start_disposal(self: &Arc<Self>, activation: &Arc<Activation>) -> Completion {
        activation
            .disposal
            .get_or_init(|| {
                let (finished, done) = watch::channel(None);
                let slot = self.clone();
                let activation = activation.clone();
                activation.draining.store(true, Ordering::Release);
                if let Some(events) = &activation.events {
                    events.revoke();
                }
                self.executor.spawn(async move {
                    let result = slot.dispose(&activation).await;
                    finished.send_replace(Some(result));
                });
                done
            })
            .clone()
    }

    async fn unmount(self: &Arc<Self>, activation: &Arc<Activation>) -> Outcome<()> {
        let mut done = self.start_disposal(activation);
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| unavailable())?
            .clone()
            .ok_or_else(unavailable)?
    }

    async fn dispose(&self, activation: &Arc<Activation>) -> Outcome<()> {
        let state = self.state.lock().await;
        let Some(worker) = state.as_ref() else {
            return Ok(());
        };
        let key = activation.scope.key();
        if !worker
            .active
            .get(&key)
            .is_some_and(|a| Arc::ptr_eq(a, activation))
        {
            return Ok(());
        }
        // An admitted call may still need to enter another scope on this worker.
        drop(state);
        let result = Worker::dispose(&activation.bridge, activation).await;
        let mut state = self.state.lock().await;
        // Shutdown or another failed disposal may have retired this worker
        // while its lifecycle lock was released. Never touch its successor.
        let Some(worker) = state.as_mut().filter(|worker| {
            worker
                .active
                .get(&key)
                .is_some_and(|a| Arc::ptr_eq(a, activation))
        }) else {
            return result;
        };
        worker.active.remove(&key);
        if result.is_err() {
            // No evidence of disposal. Leave no timer alive in this process.
            worker.bridge.abort();
        }
        if worker.active.is_empty() || result.is_err() {
            let closed = worker.bridge.close().await;
            *state = None;
            result?;
            return closed;
        }
        result
    }

    async fn finish_shutdown(&self) -> Outcome<()> {
        let mut state = self.state.lock().await;
        let Some(worker) = state.take() else {
            return Ok(());
        };
        // Withdraw every listener before awaiting any one of them. Closing
        // the pipe first would abort an admitted event without a disposer.
        let events = worker.active.values().filter_map(|a| a.events.as_ref());
        for subscriptions in events.clone() {
            subscriptions.revoke();
        }
        let results =
            futures_util::future::join_all(events.map(events::Subscriptions::drain)).await;
        let closed = worker.bridge.close().await;
        results.into_iter().collect::<Outcome<()>>()?;
        closed
    }

    fn start_shutdown(self: &Arc<Self>) -> Completion {
        self.closed.store(true, Ordering::Release);
        self.shutdown
            .get_or_init(|| {
                let (finished, done) = watch::channel(None);
                let slot = self.clone();
                self.executor.spawn(async move {
                    let result = slot.finish_shutdown().await;
                    finished.send_replace(Some(result));
                });
                done
            })
            .clone()
    }

    pub async fn close(self: &Arc<Self>) -> Outcome<()> {
        let mut done = self.start_shutdown();
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| unavailable())?
            .clone()
            .ok_or_else(unavailable)?
    }

    pub fn retire(self: Arc<Self>) {
        drop(self.start_shutdown());
    }
}

/// Opaque proof of a specific successful mount. Even identical app and
/// instance names cannot make a previously detached handle active again.
pub struct CordisService {
    slot: Arc<Slot>,
    activation: Arc<Activation>,
}

impl Drop for CordisService {
    fn drop(&mut self) {
        if Arc::strong_count(&self.activation) > 1 {
            self.slot.start_disposal(&self.activation);
        }
    }
}
