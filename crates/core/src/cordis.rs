//! Node.js lifecycle for an already approved Cordis component. This layer
//! neither grants capabilities nor chooses a provider on behalf of a caller.
mod bridge;
mod runtime;
mod service;
mod services;
#[cfg(test)]
mod tests;

use agentdrome_contracts::{Fault, Outcome, valid_id};
use runtime::Runtime;
use serde_json::Value;
pub use service::{CordisService, CordisSubscription, CordisTopic};
use service::{Mode, Slot};
use services::Bindings;
pub use services::CordisActivation;
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

/// Created by the host executor after resolving an exact local service.
/// Call metadata is checked here and never forwarded as an opaque object.
pub(crate) struct CordisCall<'a> {
    pub plugin: &'a CordisPlugin,
    pub call: &'a agentdrome_contracts::Call,
    pub generation: u64,
    pub id: uuid::Uuid,
    pub deadline: tokio::time::Instant,
    pub services: &'a [String],
    pub lease: Option<crate::registry::Lease>,
}

/// Identity fixed by the host's trusted installation record. The entry is a
/// single prebuilt ESM file, never a package name, URL or command line.
#[derive(Clone, PartialEq, Eq)]
pub struct CordisPlugin {
    pub id: String,
    pub entry: PathBuf,
    pub sha256: String,
}

/// The caller has already resolved this exact capability set and generation.
pub struct CordisScope {
    pub app: String,
    pub instance: String,
    pub generation: u64,
    pub capabilities: Vec<String>,
}

fn unavailable() -> Fault {
    Fault::new("cordis_unavailable", "Cordis process unavailable")
}

fn deadline() -> Fault {
    Fault::new("cordis_timeout", "Cordis operation timed out")
}

fn validate(plugin: &CordisPlugin, scope: &CordisScope) -> Outcome<()> {
    let mut unique = HashSet::new();
    if !valid_id(&plugin.id)
        || !plugin.entry.is_absolute()
        || plugin.entry.extension().is_none_or(|ext| ext != "mjs")
        || plugin.sha256.len() != 64
        || !plugin
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !(scope.app.is_empty() || valid_id(&scope.app))
        || !valid_id(&scope.instance)
        || !(1..=256).contains(&scope.capabilities.len())
        || !scope
            .capabilities
            .iter()
            .all(|id| valid_id(id) && !id.starts_with("plugin.") && unique.insert(id))
    {
        return Err(Fault::new(
            "invalid_request",
            "Invalid Cordis component or scope",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Pool {
    closed: bool,
    services: HashMap<String, Weak<Slot>>,
    temporary: Vec<Weak<Slot>>,
}

impl Pool {
    fn close(&mut self) -> Vec<Arc<Slot>> {
        self.closed = true;
        self.services
            .values()
            .chain(&self.temporary)
            .filter_map(Weak::upgrade)
            .collect()
    }
}

/// One supervisor per private node home. Construction performs no discovery,
/// process startup, state writes or checks of optional runtime dependencies.
pub struct CordisSupervisor {
    runtime: Runtime,
    pool: Mutex<Pool>,
}

impl CordisSupervisor {
    pub const VERSION: &'static str = "4.3.0";

    #[cfg(test)]
    pub(crate) fn resources_for_test(&mut self, path: PathBuf) {
        self.runtime.resources = path;
    }

    pub fn for_home(home: &Path) -> Outcome<Self> {
        let path = env::current_exe().map_err(|_| unavailable())?;
        let resources = path
            .parent()
            .ok_or_else(unavailable)?
            .join("runtime/cordis");
        Ok(Self {
            runtime: Runtime {
                home: home.to_path_buf(),
                resources,
                node: env::var_os("AGENTDROME_NODE_BIN").map(PathBuf::from),
                search: env::var_os("PATH").unwrap_or_default(),
            },
            pool: Mutex::default(),
        })
    }

    /// Explicit local diagnostic. Never mounts a plugin or opens a node home.
    pub async fn probe(&self) -> Outcome<String> {
        self.runtime.probe().await
    }

    fn slot(&self, id: &str, temporary: bool) -> Outcome<Arc<Slot>> {
        let mut pool = self.pool.lock().map_err(|_| unavailable())?;
        if pool.closed {
            return Err(unavailable());
        }
        pool.temporary.retain(|s| s.strong_count() != 0);
        pool.services.retain(|_, s| s.strong_count() != 0);
        if !temporary && let Some(slot) = pool.services.get(id).and_then(Weak::upgrade) {
            return Ok(slot);
        }
        let slot = Arc::new(Slot::new());
        if temporary {
            pool.temporary.push(Arc::downgrade(&slot));
        } else {
            pool.services.insert(id.to_owned(), Arc::downgrade(&slot));
        }
        Ok(slot)
    }

    pub async fn mount(&self, plugin: &CordisPlugin, scope: CordisScope) -> Outcome<CordisService> {
        validate(plugin, &scope)?;
        self.slot(&plugin.id, false)?
            .mount(&self.runtime, plugin, scope, Mode::Service, None)
            .await
    }

    /// A dependency-aware scope advertises all handlers, including those
    /// waiting for a service. Only the independently verified subset is ready.
    pub async fn mount_with_services(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        activation: CordisActivation,
    ) -> Outcome<CordisService> {
        self.mount_bound(plugin, scope, activation, Mode::Service)
            .await
    }

    /// Negotiate the optional event extension on a resident worker only.
    /// Mounting by itself does not grant any subscription.
    pub async fn mount_with_events(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        activation: CordisActivation,
    ) -> Outcome<CordisService> {
        self.mount_bound(plugin, scope, activation, Mode::Events)
            .await
    }

    pub(crate) async fn mount_cli_with_services(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        activation: CordisActivation,
    ) -> Outcome<CordisService> {
        self.mount_bound(plugin, scope, activation, Mode::Cli).await
    }

    async fn mount_bound(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        activation: CordisActivation,
        mode: Mode,
    ) -> Outcome<CordisService> {
        validate(plugin, &scope)?;
        let bindings = Bindings::new(&scope, activation)?;
        self.slot(&plugin.id, mode == Mode::Cli)?
            .mount(&self.runtime, plugin, scope, mode, Some(bindings))
            .await
    }

    /// A standalone CLI invocation owns an independent short-lived runtime.
    pub async fn invoke_cli(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        capability: &str,
        input: Value,
    ) -> Outcome<Value> {
        validate(plugin, &scope)?;
        service::check_capability(&scope, capability)?;
        let handle = self
            .slot(&plugin.id, true)?
            .mount(&self.runtime, plugin, scope, Mode::Cli, None)
            .await?;
        Self::once(handle, capability, input).await
    }

    /// Like invoke_cli, this standalone API has no callback authority.
    /// Injected calls use the executor's scoped invocation and verified lease.
    pub async fn invoke_cli_with_services(
        &self,
        plugin: &CordisPlugin,
        scope: CordisScope,
        activation: CordisActivation,
        capability: &str,
        input: Value,
    ) -> Outcome<Value> {
        service::check_capability(&scope, capability)?;
        let handle = self
            .mount_cli_with_services(plugin, scope, activation)
            .await?;
        Self::once(handle, capability, input).await
    }

    async fn once(handle: CordisService, capability: &str, input: Value) -> Outcome<Value> {
        let result = handle.invoke(capability, input).await;
        let cleanup = handle.unmount().await;
        let value = result?;
        cleanup?;
        Ok(value)
    }

    pub async fn shutdown(&self) -> Outcome<()> {
        let slots = self.pool.lock().map_err(|_| unavailable())?.close();
        let results = futures_util::future::join_all(slots.iter().map(|slot| slot.close())).await;
        results.into_iter().collect()
    }
}

impl Drop for CordisSupervisor {
    fn drop(&mut self) {
        if let Ok(pool) = self.pool.get_mut() {
            for slot in pool.close() {
                slot.retire();
            }
        }
    }
}
