//! Each node home has one supervisor. A CLI call owns a temporary scope.
//! The HTTP host additionally reconciles enabled scopes after publication.
mod events;
mod plan;
mod published;
mod recovery;
mod services;
mod stage;
mod worker;

use crate::{CordisPlugin, CordisService, CordisSupervisor, Core};
use agentdrome_contracts::{Fault, Outcome};
use plan::Plan;
pub(crate) use plan::Resolver;
pub use services::ScriptServices;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
};
use tokio::sync::{Mutex as AsyncMutex, watch};
use worker::Worker;

const CLI: u8 = 0;
const SERVER: u8 = 1;
const STOPPED: u8 = 2;
const MAX_PLUGINS: usize = 128;
const MAX_SCOPES: usize = 64;

pub(crate) struct Host {
    runtime: OnceLock<Outcome<CordisSupervisor>>,
    owner: OnceLock<std::sync::Weak<Core>>,
    changes: watch::Receiver<u64>,
    mode: Arc<AtomicU8>,
    next: AtomicU64,
    workers: Mutex<BTreeMap<String, Arc<AsyncMutex<Worker>>>>,
    published: Arc<published::Published>,
}

fn busy() -> Fault {
    Fault::new("busy", "Cordis host capacity reached")
}

fn stale() -> Fault {
    Fault::new("conflict", "Cordis configuration changed")
}

pub(crate) struct Session {
    pub service: Arc<CordisService>,
    pub generation: u64,
    pub services: Vec<String>,
    pub temporary: bool,
}

impl Host {
    /// Read one target without starting a worker or waiting for an in-flight
    /// mount. A standalone CLI has no resident scopes to report.
    pub(crate) fn acknowledged(
        &self,
        request: &agentdrome_contracts::Invoke,
    ) -> Option<BTreeMap<String, Vec<String>>> {
        match self.mode.load(Ordering::Acquire) {
            CLI => return None,
            SERVER => {}
            _ => return Some(BTreeMap::new()),
        }
        let target = plan::Target {
            app: request.app.clone(),
            instance: request.instance.clone(),
        };
        let workers = self.workers.lock().unwrap().clone();
        Some(
            workers
                .into_iter()
                .filter_map(|(id, worker)| {
                    let (_, capabilities) = worker.try_lock().ok()?.acknowledged(&target)?;
                    Some((id, capabilities))
                })
                .collect(),
        )
    }

    /// A navigation read cannot discover or launch a script. Only a complete
    /// acknowledgement for this exact resident scope publishes an entry.
    pub(crate) fn page_activation(
        &self,
        plugin: &str,
        request: &agentdrome_contracts::Invoke,
    ) -> Option<u64> {
        if self.mode.load(Ordering::Acquire) != SERVER {
            return None;
        }
        let worker = self.workers.lock().unwrap().get(plugin)?.clone();
        let (generation, capabilities) = worker.try_lock().ok()?.acknowledged(&plan::Target {
            app: request.app.clone(),
            instance: request.instance.clone(),
        })?;
        capabilities
            .contains(&request.capability)
            .then_some(generation)
    }

    #[cfg(test)]
    pub(crate) fn test_runtime(&self, runtime: CordisSupervisor) {
        assert!(self.runtime.set(Ok(runtime)).is_ok());
    }

    pub fn new(changes: watch::Receiver<u64>) -> Self {
        Self {
            runtime: OnceLock::new(),
            owner: OnceLock::new(),
            changes,
            mode: Arc::new(AtomicU8::new(CLI)),
            next: AtomicU64::new(1),
            workers: Mutex::default(),
            published: Arc::default(),
        }
    }

    fn supervisor(&self, home: &Path) -> Outcome<&CordisSupervisor> {
        self.runtime
            .get_or_init(|| CordisSupervisor::for_home(home))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn serial(&self) -> Outcome<u64> {
        self.next
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| busy())
    }

    fn current(&self, epoch: u64) -> Outcome<()> {
        if self.mode.load(Ordering::Acquire) == STOPPED || *self.changes.borrow() != epoch {
            return Err(stale());
        }
        Ok(())
    }

    fn worker(&self, id: &str) -> Outcome<Arc<AsyncMutex<Worker>>> {
        let mut workers = self.workers.lock().unwrap();
        if let Some(worker) = workers.get(id) {
            return Ok(worker.clone());
        }
        if workers.len() >= MAX_PLUGINS {
            return Err(busy());
        }
        let worker: Arc<AsyncMutex<Worker>> = Arc::default();
        workers.insert(id.to_owned(), worker.clone());
        Ok(worker)
    }

    pub async fn acquire(&self, home: &Path, plan: Plan) -> Outcome<Session> {
        self.current(plan.epoch)?;
        if self.mode.load(Ordering::Acquire) == CLI {
            let generation = self.serial()?;
            let runtime = self.supervisor(home)?;
            let service = runtime
                .mount_cli_with_services(&plan.plugin, plan.scope(generation), plan.activation())
                .await?;
            return Ok(Session {
                service: Arc::new(service),
                generation,
                services: plan.providers.into_keys().collect(),
                temporary: true,
            });
        }
        // Serialize changes only within this plugin. No host lock is held
        // when plugin code can make a callback into the routing graph.
        let id = plan.plugin.id.clone();
        let worker = self.worker(&id)?;
        let mut lane = worker.lock().await;
        let result = lane.serve(self, home, plan).await;
        self.published.update(&id, &lane);
        result
    }
}
