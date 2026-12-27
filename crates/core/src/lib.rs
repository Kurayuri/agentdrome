//! Local authority for one Agentdrome home. The process lock, mutation gate
//! and pinned plugin selection are shared by all frontends and transports.
mod backend;
mod binding;
mod builtin;
#[cfg(target_os = "linux")]
mod cordis;
mod execute;
mod lifecycle;
mod management;
#[cfg(target_os = "linux")]
pub mod package;
#[cfg(all(test, unix))]
mod pairing_tests;
mod policy;
mod process;
mod registry;
mod storage;
mod transfer;
pub use transfer::{Transfer, TransferChecks};

pub use agentdrome_contracts::PluginSource;
use agentdrome_contracts::*;
pub use builtin::Handler as BuiltinHandler;
#[cfg(target_os = "linux")]
pub use cordis::{
    CordisActivation, CordisPlugin, CordisScope, CordisService, CordisSubscription,
    CordisSupervisor, CordisTopic,
};
use execute::Executor;
pub use execute::{Stream, StreamGuard};
pub use lifecycle::events::{ServiceEvent, ServiceEventGuard, ServiceEvents};
pub use lifecycle::resources::{
    Cleanup as ServiceCleanup, Registration as ServiceResources, Token as ServiceToken,
};
pub use policy::Grants;
pub use registry::{Bundled, CatalogEntry, Member, Suite, WebCandidate, WebChange, check_manifest};
use registry::{Registry, bad};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex as SyncMutex},
    time::{Duration, Instant},
};
pub use storage::{HostBusy, Store, private_dir, write_private};
use tokio::sync::{Mutex, RwLock, Semaphore, broadcast};
use uuid::Uuid;

fn internal_error(_: impl std::fmt::Display) -> Fault {
    Fault::new("storage_error", "Host could not access its private state")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Cli,
    Local,
    Remote,
    /// Local, separately approved access. The issuer provides a new ID for
    /// every authorization, so previews cannot be confirmed after rotation.
    Scoped {
        id: Uuid,
        generation: u64,
        until: Instant,
    },
}

struct Pending {
    request: Invoke,
    preview: Value,
    plugin: String,
    generation: u64,
    pairing: u64,
    from: Origin,
    expires: Instant,
    bytes: usize,
    trace: String,
}

#[derive(Default)]
struct Pairing {
    destination: Option<String>,
    generation: u64,
}

pub struct Core {
    pub node: Node,
    pairing: SyncMutex<Pairing>,
    store: Store,
    registry: registry::State,
    lifecycle: lifecycle::Lifecycle,
    pending: Mutex<HashMap<String, Pending>>,
    mutation: RwLock<()>,
    permits: Semaphore,
    events: broadcast::Sender<Audit>,
    grants: Grants,
}

impl Core {
    pub async fn open(
        store: Store,
        node: Node,
        bundled: Vec<Bundled>,
        grants: Grants,
    ) -> anyhow::Result<Arc<Self>> {
        let registry = Registry::load(&store, bundled, &grants).await?;
        store.set("identity", &node)?;
        Ok(Self::assemble(store, node, registry, grants))
    }

    /// A stopped installation still answers authenticated supervisor requests.
    /// Do not discover, start, load or repair any installed plugin in this mode.
    pub fn maintenance(store: Store, node: Node) -> Arc<Self> {
        Self::assemble(store, node, Registry::default(), Grants::default())
    }

    fn assemble(store: Store, node: Node, registry: Registry, grants: Grants) -> Arc<Self> {
        let lifecycle = lifecycle::Lifecycle::default();
        Arc::new(Self {
            node,
            pairing: SyncMutex::default(),
            store,
            registry: registry::State::new(registry, lifecycle.clone(), grants.clone()),
            lifecycle,
            pending: Mutex::new(HashMap::new()),
            mutation: RwLock::new(()),
            permits: Semaphore::new(32),
            events: broadcast::channel(128).0,
            grants,
        })
    }
    pub fn store(&self) -> &Store {
        &self.store
    }
    pub fn pin_hub(&self, identity: String) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.node.role == Role::Node && !identity.is_empty(),
            "invalid hub identity"
        );
        let mut pairing = self.pairing.lock().unwrap();
        anyhow::ensure!(pairing.generation == 0, "already pinned to a hub");
        pairing.destination = Some(identity);
        pairing.generation = 1;
        Ok(())
    }

    /// Publish only a transport-validated destination, under the same trust
    /// change that replaces active links. Existing calls retain their original
    /// destination; a later retry must re-read the matching queue lane.
    pub fn replace_hub(&self, identity: Option<String>) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.node.role == Role::Node && identity.as_ref().is_none_or(|id| !id.is_empty()),
            "invalid hub identity"
        );
        let mut pairing = self.pairing.lock().unwrap();
        if pairing.destination != identity {
            pairing.destination = identity;
            pairing.generation += 1;
        }
        Ok(())
    }

    fn pairing_generation(&self) -> u64 {
        self.pairing.lock().unwrap().generation
    }
    pub async fn expire_previews(&self) {
        self.pending
            .lock()
            .await
            .retain(|_, p| p.expires > Instant::now());
    }
    pub async fn forget_previews(&self, origin: Origin) {
        self.pending.lock().await.retain(|_, p| p.from != origin);
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Audit> {
        self.events.subscribe()
    }
    pub async fn snapshot(&self, nodes: Vec<Node>) -> Snapshot {
        let mut node = self.node.clone();
        node.last_seen = now();
        self.registry.read().await.snapshot(node, nodes)
    }
    pub async fn generation(&self) -> u64 {
        self.registry.read().await.generation
    }
    /// Inspect the selected contract without starting its executable.
    pub async fn resolved_capability(&self, req: &Invoke) -> Outcome<Capability> {
        let registry = self.registry.read().await;
        Ok(registry.select(req)?.capability(&req.capability)?.clone())
    }
    /// Supply a private local report only to the reviewed bundled reader
    /// selected by the registry. Never fall back to a replacement reader.
    pub async fn builtin_query(&self, req: &Invoke, id: &str, generation: u64) -> Outcome<Value> {
        let registry = self.registry.pin().await;
        let p = registry.select(req)?;
        if registry.generation != generation
            || !p.is_distribution()
            || p.id() != id
            || p.capability(&req.capability)?.effect != Effect::Read
        {
            return Err(Fault::new("conflict", "Required local reader changed"));
        }
        let call = self.prepare(req, &self.node.id, Phase::Query, None);
        self.executor(&registry).call(p, &call, None).await
    }

    /// Pin the approved built-in implementations and their effect types
    /// without invoking them. The callback cannot await completion under
    /// the registry lock.
    pub async fn admit_local<T>(
        &self,
        generation: u64,
        requirements: &[(Invoke, &str, Effect)],
        commit: impl FnOnce() -> Outcome<T> + Send,
    ) -> Outcome<T> {
        let registry = self.registry.read().await;
        if registry.generation != generation {
            return Err(Fault::new(
                "conflict",
                "Plugin bindings changed during approval",
            ));
        }
        for (req, id, effect) in requirements {
            let selected = registry.select(req)?;
            if selected.id() != *id
                || !selected.is_distribution()
                || selected.capability(&req.capability)?.effect != *effect
            {
                return Err(Fault::new(
                    "unavailable",
                    "Required built-in reader is unavailable",
                ));
            }
        }
        commit()
    }

    /// Discover the explicit application targets of one scheduled capability.
    /// A wildcard plugin can still be invoked directly by callers.
    pub async fn applications(&self, capability: &str) -> std::collections::BTreeSet<String> {
        let registry = self.registry.read().await;
        registry
            .plugins
            .values()
            .filter(|p| p.info.status == "ready" && p.info.manifest.find(capability).is_some())
            .flat_map(|p| p.info.manifest.apps.iter())
            .filter(|app| {
                registry
                    .select(&Invoke::new(capability, Value::Null).app(app.as_str()))
                    .is_ok_and(|p| self.grants.can_automate(p.id(), capability))
            })
            .cloned()
            .collect()
    }
    pub async fn diagnose(&self) -> Outcome<Value> {
        let registry = self.registry.pin().await;
        tokio::task::spawn_blocking(move || registry.diagnostics())
            .await
            .map_err(internal_error)
    }
    pub async fn inspect(&self, exe: &Path) -> Outcome<Value> {
        self.registry.pin().await.inspect(&self.store, exe).await
    }
    pub async fn install(&self, exe: &Path, allow: &[String]) -> Outcome<PluginInfo> {
        let _lock = self.mutation.write().await;
        let mut registry = self.registry.write().await;
        let result = registry.install(&self.store, exe, allow).await?;
        self.log(
            &Invoke::new("plugin.install", Value::Null),
            &result.manifest.id,
            "installed",
            "",
        )?;
        Ok(result)
    }
    fn log(&self, req: &Invoke, plugin: &str, status: &str, message: &str) -> Outcome<()> {
        self.record(req, plugin, status, message, None)
    }
    fn record(
        &self,
        req: &Invoke,
        plugin: &str,
        status: &str,
        message: &str,
        trace: Option<&str>,
    ) -> Outcome<()> {
        let entry = Audit {
            id: Uuid::new_v4().to_string(),
            operation: trace.map(str::to_owned),
            at: now(),
            capability: req.capability.clone(),
            app: req.app.clone(),
            instance: req.instance.clone(),
            plugin: plugin.into(),
            status: status.into(),
            message: message.into(),
        };
        self.store.append(&entry).map_err(internal_error)?;
        let _ = self.events.send(entry);
        Ok(())
    }
    fn executor<'a>(&'a self, registry: &'a Registry) -> Executor<'a> {
        Executor {
            store: &self.store,
            registry,
            grants: &self.grants,
            lifecycle: &self.lifecycle,
        }
    }
    fn prepare(&self, req: &Invoke, node: &str, phase: Phase, preview: Option<Value>) -> Call {
        Call {
            capability: req.capability.clone(),
            app: req.app.clone(),
            instance: req.instance.clone(),
            input: req.input.clone(),
            node: node.to_owned(),
            local_node: self.node.id.clone(),
            hub_id: self.pairing.lock().unwrap().destination.clone(),
            role: self.node.role,
            phase,
            preview,
        }
    }

    /// Callers cannot set effect, phase, or select an implementation.
    pub async fn invoke(&self, req: Invoke, from: Origin) -> Outcome<Reply> {
        self.invoke_limited(req, from, false).await
    }

    async fn invoke_limited(
        &self,
        mut req: Invoke,
        from: Origin,
        read_only: bool,
    ) -> Outcome<Reply> {
        let pairing = self.pairing_generation();
        let scoped = self.grants.scoped.contains(req.capability.as_str());
        if (scoped && matches!(from, Origin::Local | Origin::Remote))
            || (!scoped && matches!(from, Origin::Scoped { .. }))
        {
            return Err(Fault::new(
                "forbidden",
                "Use the authorized local interface",
            ));
        }
        if req.instance.is_empty() {
            req.instance = "default".into();
        }
        if (!req.node.is_empty() && req.node != self.node.id)
            || req
                .expected_plugin
                .as_ref()
                .is_some_and(|p| !valid_id(p) || req.capability.starts_with("plugin."))
            || !valid_id(&req.capability)
            || !valid_id(&req.instance)
            || (!req.app.is_empty() && !valid_id(&req.app))
            || !req.input.is_object()
        {
            return Err(bad(
                "Expected valid capability, app, instance and object input",
            ));
        }
        let _slot = self
            .permits
            .try_acquire()
            .map_err(|_| Fault::new("busy", "Host request limit reached"))?;
        let (plugin, generation, preview) = if req.capability.starts_with("plugin.") {
            if read_only
                || from == Origin::Remote
                || matches!(
                    req.capability.as_str(),
                    "plugin.authorize" | "plugin.suite" | "plugin.upgrade" | "plugin.rollback"
                ) && from != Origin::Cli
            {
                return Err(Fault::new("forbidden", "Manage plugins on the target host"));
            }
            if matches!(
                req.capability.as_str(),
                "plugin.upgrade" | "plugin.rollback"
            ) {
                let mut draft = self.registry.read().await.clone();
                (
                    "host".to_string(),
                    draft.generation,
                    draft.release(&self.store, &req, None).await?,
                )
            } else if let Some(checker) = self.checker(&req) {
                let (draft, summary) = self.checked_binding(&req, checker, false).await?;
                ("host".to_string(), draft.generation, summary)
            } else {
                let mut registry = self.registry.write().await;
                (
                    "host".to_string(),
                    registry.generation,
                    registry.manage(&self.store, &req, false)?,
                )
            }
        } else {
            let registry = self.registry.pin().await;
            let p = registry.select(&req)?;
            let cap = p.capability(&req.capability)?;
            if let Origin::Scoped {
                generation, until, ..
            } = from
                && (generation != registry.generation
                    || Instant::now() >= until
                    || !p.is_distribution()
                    || cap.visibility != Visibility::Local
                    || req.expected_plugin.as_deref() != Some(p.id()))
            {
                return Err(Fault::new("forbidden", "Local authorization has changed"));
            }
            if read_only && cap.effect != Effect::Read
                || cap.visibility == Visibility::Private
                || from == Origin::Remote && cap.visibility != Visibility::Public
            {
                return Err(Fault::new(
                    "forbidden",
                    "Capability is unavailable on this interface",
                ));
            }
            if req
                .expected_plugin
                .as_deref()
                .is_some_and(|expected| expected != p.id())
            {
                return Err(Fault::new(
                    "conflict",
                    "绑定的插件已变化，未发送表单内容。请刷新后重新核对。",
                ));
            }
            let phase = if cap.effect == Effect::Read {
                Phase::Query
            } else {
                Phase::Preview
            };
            let call = self.prepare(&req, &self.node.id, phase.clone(), None);
            let result = self.executor(&registry).call(p, &call, None).await?;
            if phase == Phase::Query {
                return Ok(Reply::ok(result));
            }
            (p.id().to_owned(), registry.generation, result)
        };
        let id = Uuid::new_v4().to_string();
        let trace = Uuid::new_v4().to_string();
        let bytes = serde_json::to_vec(&(&req, &preview))
            .map_err(internal_error)?
            .len();
        let mut pending = self.pending.lock().await;
        pending.retain(|_, p| p.expires > Instant::now());
        if pending.len() >= 128
            || bytes + pending.values().map(|p| p.bytes).sum::<usize>() > 24 * 1024 * 1024
        {
            return Err(Fault::new(
                "busy",
                "Too many operations awaiting confirmation",
            ));
        }
        if self.pairing_generation() != pairing {
            return Err(Fault::new("conflict", "Pairing changed. Preview again."));
        }
        self.record(&req, &plugin, "preview", "", Some(&trace))?;
        let ttl = Instant::now() + Duration::from_secs(120);
        pending.insert(
            id.clone(),
            Pending {
                request: req,
                preview: preview.clone(),
                plugin,
                generation,
                pairing,
                from,
                bytes,
                trace,
                expires: match from {
                    Origin::Scoped { until, .. } => ttl.min(until),
                    _ => ttl,
                },
            },
        );
        Ok(Reply {
            status: "preview".into(),
            result: preview,
            operation_id: Some(id),
        })
    }
    pub async fn confirm(&self, id: &str, from: Origin) -> Outcome<Reply> {
        let op = {
            let mut pending = self.pending.lock().await;
            if pending.get(id).is_some_and(|p| p.from != from) {
                return Err(Fault::new("forbidden", "Confirm on the original interface"));
            }
            pending
                .remove(id)
                .ok_or_else(|| Fault::new("expired", "Preview expired or already confirmed"))?
        };
        if op.expires <= Instant::now() {
            return Err(Fault::new("expired", "Preview is no longer valid"));
        }
        let _drain = self.drain_selection(&op.request, op.generation).await?;
        let _lock = self.mutation.write().await;
        if let Origin::Scoped { until, .. } = from
            && Instant::now() >= until
        {
            return Err(Fault::new("forbidden", "Local authorization has expired"));
        }
        if op.expires <= Instant::now() {
            return Err(Fault::new("expired", "Preview is no longer valid"));
        }
        if self.pairing_generation() != op.pairing {
            return Err(Fault::new("conflict", "Pairing changed. Preview again."));
        }
        let req = &op.request;
        let record = |status: &str, message: &str| {
            self.record(req, &op.plugin, status, message, Some(&op.trace))
        };
        record("started", "")?;
        let result = self.apply(&op).await;
        let (status, message) = match &result {
            Ok(value) => (
                match value["status"].as_str() {
                    Some("failed") => "failed",
                    Some("partial") => "partial",
                    _ => "ok",
                },
                "",
            ),
            Err(e) => (
                if e.code == "outcome_unknown" {
                    "unknown"
                } else {
                    "failed"
                },
                e.code.as_str(),
            ),
        };
        record(status, message).map_err(|_| {
            Fault::new(
                "outcome_unknown",
                "Could not record the final result. Verify state before retrying.",
            )
        })?;
        result.map(Reply::ok)
    }
    async fn apply(&self, op: &Pending) -> Outcome<Value> {
        let stale = || Fault::new("conflict", "The target or binding changed. Preview again.");
        let req = &op.request;
        if let Some(checker) = self.checker(req) {
            if self.generation().await != op.generation {
                return Err(stale());
            }
            if op.preview["review"]["safe"] != true {
                return Err(bad("Complete a successful preflight before confirming"));
            }
            let (draft, summary) = self.checked_binding(req, checker, true).await?;
            if summary != op.preview {
                return Err(stale());
            }
            if summary["review"]["safe"] != true {
                return Err(bad(
                    "Binding preflight failed. Resolve the reported conflicts first.",
                ));
            }
            let mut registry = self.registry.write().await;
            if registry.generation != op.generation {
                return Err(stale());
            }
            registry.publish_binding(&self.store, draft)?;
            return Ok(summary);
        }
        if req.capability.starts_with("plugin.") {
            let mut registry = self.registry.write().await;
            if registry.generation != op.generation {
                return Err(stale());
            }
            if matches!(
                req.capability.as_str(),
                "plugin.upgrade" | "plugin.rollback"
            ) {
                return registry.release(&self.store, req, Some(&op.preview)).await;
            }
            return registry.manage(&self.store, req, true);
        }
        let registry = self.registry.read().await;
        let plugin = registry.select(req)?;
        if registry.generation != op.generation || plugin.id() != op.plugin {
            return Err(stale());
        }
        let executor = self.executor(&registry);
        let preview = self.prepare(req, &self.node.id, Phase::Preview, None);
        if executor.call(plugin, &preview, None).await? != op.preview {
            return Err(stale());
        }
        let call = self.prepare(req, &self.node.id, Phase::Apply, Some(op.preview.clone()));
        if self.pairing_generation() != op.pairing {
            return Err(stale());
        }
        executor.call(plugin, &call, None).await.map_err(|err| {
            if matches!(err.code.as_str(), "plugin_timeout" | "plugin_protocol") {
                Fault::new(
                    "outcome_unknown",
                    "Connection lost during operation. Check current state before retrying.",
                )
            } else {
                err
            }
        })
    }
    /// The scheduler already serializes each logical lane. Only an explicitly
    /// trusted bundled implementation can share the gate with another lane.
    /// State migration, registry changes and user writes require exclusivity.
    pub async fn scheduled(&self, req: &Invoke, trusted: &str) -> Outcome<Value> {
        self.scheduled_checked(req, trusted, |_| true).await
    }

    /// Revalidate the scheduler's admission decision after any wait for
    /// registry changes, migration or other writers, before spawning a plugin.
    pub async fn scheduled_checked(
        &self,
        req: &Invoke,
        trusted: &str,
        admit: impl FnOnce(u64) -> bool + Send,
    ) -> Outcome<Value> {
        let shared = self.mutation.read().await;
        let mut registry = self.registry.read().await;
        let concurrent = registry.select(req).is_ok_and(|plugin| {
            plugin.is_distribution()
                && plugin.id() == trusted
                && plugin
                    .capability(&req.capability)
                    .is_ok_and(|c| c.effect == Effect::Refresh)
        });
        let _exclusive;
        if !concurrent {
            drop(registry);
            drop(shared);
            _exclusive = self.mutation.write().await;
            registry = self.registry.read().await;
        }
        if !admit(registry.generation) {
            return Err(Fault::new(
                "schedule_cancelled",
                "Schedule or source changed",
            ));
        }
        let plugin = registry.select(req)?;
        if !self.grants.can_automate(plugin.id(), &req.capability) {
            return Err(Fault::new("forbidden", "Manual confirmation required"));
        }
        let phase = if plugin.capability(&req.capability)?.effect == Effect::Read {
            Phase::Query
        } else {
            Phase::Apply
        };
        let call = self.prepare(req, &self.node.id, phase, None);
        self.executor(&registry).call(plugin, &call, None).await
    }
    /// Resolve actual host authority, never an adapter-reported identity.
    /// Admission must check the selection again at dispatch.
    pub async fn verified_source(&self, req: &Invoke) -> Outcome<(String, PluginSource)> {
        let registry = self.registry.read().await;
        let p = registry.select(req)?;
        registry.verify_executable(p)?;
        Ok((p.id().to_owned(), p.source))
    }

    /// For trusted in-process adapters only. Do not expose this as a generic
    /// endpoint. Each ingress must have an explicit list of allowed operations.
    pub async fn service(
        &self,
        req: &Invoke,
        source: &str,
        stream: Option<Stream>,
    ) -> Outcome<Value> {
        self.service_checked(req, source, stream, |_| Ok(())).await
    }
    /// Authorize the actual stream recipient before spawning it or passing
    /// any bytes. A registry change may affect later streams but cannot
    /// change an established stream or its dependency graph.
    pub async fn stream_checked(
        &self,
        req: &Invoke,
        source: &str,
        stream: Stream,
        admit: impl FnOnce(&Capability, &PluginInfo, Option<&str>, PluginSource) -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        self.stream_guarded(req, source, stream, |cap, info, digest, origin, _| {
            admit(cap, info, digest, origin)
        })
        .await
    }

    /// Public stream relays must also check queued frames after withdrawal.
    pub async fn stream_guarded(
        &self,
        req: &Invoke,
        source: &str,
        stream: Stream,
        admit: impl FnOnce(
            &Capability,
            &PluginInfo,
            Option<&str>,
            PluginSource,
            StreamGuard,
        ) -> Outcome<()>
        + Send,
    ) -> Outcome<Value> {
        let snapshot = self.registry.pin().await;
        let p = snapshot.select(req)?;
        let cap = p.capability(&req.capability)?;
        let phase = if cap.effect == Effect::Read {
            Phase::Query
        } else {
            Phase::Apply
        };
        let call = self.prepare(req, source, phase, None);
        self.executor(&snapshot)
            .stream(p, &call, stream, |guard| {
                admit(
                    cap,
                    &p.info,
                    snapshot.installed_digest(p.id()),
                    p.source,
                    guard,
                )
            })
            .await
    }

    /// Admission is checked against the exact manifest pinned for the call.
    /// A prior discovery probe cannot guarantee that a binding stayed put.
    pub async fn service_checked(
        &self,
        req: &Invoke,
        source: &str,
        stream: Option<Stream>,
        admit: impl FnOnce(&Capability) -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        self.admitted_service(req, source, stream, None, admit)
            .await
    }

    /// Only local host adapters may use this entry point. Check against the
    /// actual prepared call after any wait on the write gate, not a separate
    /// lookup before starting a queue or catalog operation.
    pub async fn service_for_hub(&self, req: &Invoke, destination: &str) -> Outcome<Value> {
        self.admitted_service(req, &self.node.id, None, Some(destination), |_| Ok(()))
            .await
    }

    async fn admitted_service(
        &self,
        req: &Invoke,
        source: &str,
        stream: Option<Stream>,
        destination: Option<&str>,
        admit: impl FnOnce(&Capability) -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        // The write gate is always acquired *before* the registry. A read
        // (notably a credential callback) must never queue behind its caller.
        // A stream pins its plugin for its lifetime but is not a state writer.
        if let Some(stream) = stream {
            return self
                .stream_checked(req, source, stream, |cap, _, _, _| admit(cap))
                .await;
        }
        let writes = self
            .registry
            .read()
            .await
            .select(req)?
            .capability(&req.capability)?
            .effect
            != Effect::Read;
        let _gate = if writes || self.grants.serialized.contains(req.capability.as_str()) {
            Some(self.mutation.write().await)
        } else {
            None
        };
        let registry = self.registry.pin().await;
        let p = registry.select(req)?;
        let cap = p.capability(&req.capability)?;
        admit(cap)?;
        if !writes && cap.effect != Effect::Read {
            return Err(Fault::new(
                "conflict",
                "Binding changed during service request",
            ));
        }
        let phase = if cap.effect == Effect::Read {
            Phase::Query
        } else {
            Phase::Apply
        };
        let call = self.prepare(req, source, phase, None);
        if destination.is_some() && call.hub_id.as_deref() != destination {
            return Err(Fault::new("offline", "Hub pairing changed"));
        }
        self.executor(&registry).call(p, &call, stream).await
    }
}
