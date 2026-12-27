//! Composition root. Only the distribution chooses bundled plugins and
//! privileged workflows. Neither the kernel nor the UI imports a plugin.
mod ingest;
#[cfg(target_os = "linux")]
pub(crate) mod retry;
use crate::{
    distribution::{grants, plugins, replace},
    relay::Relay,
};
use agentdrome_contracts::*;
use agentdrome_core::{Core, Origin, Store};
use agentdrome_transport::{Events, Handler, Identity, Network, PublicIdentity, Request};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Startup {
    Standard,
    Inventory,
}

pub struct App {
    pub core: Arc<Core>,
    pub network: Arc<Network>,
    pub relay: Relay,
    pub public: PublicIdentity,
    pub fleet: crate::fleet::Fleet,
    opened: Instant,
    serving: AtomicBool,
    #[cfg(target_os = "linux")]
    pub probes: crate::probes::Jobs,
    #[cfg(target_os = "linux")]
    pub management: crate::management::Management,
}
pub fn invalid() -> Fault {
    Fault::new("invalid_request", "Invalid request parameters")
}
fn management_required() -> Fault {
    Fault::new(
        "forbidden",
        "Open the management console for reviewed changes",
    )
}

fn forbidden() -> Fault {
    Fault::new("forbidden", "Operation is unavailable to this principal")
}

impl App {
    pub async fn open(dir: &Path, role: Option<Role>, name: Option<&str>) -> Result<Arc<Self>> {
        Self::open_with(dir, role, name, Startup::Standard).await
    }

    pub(crate) async fn open_with(
        dir: &Path,
        role: Option<Role>,
        name: Option<&str>,
        startup: Startup,
    ) -> Result<Arc<Self>> {
        let opened = Instant::now();
        let store = Store::open(dir)?;
        // Exclusive ownership proves that a previous session's marker is
        // stale, including after unclean shutdown. Never reuse its endpoint.
        let marker = store.home().join("endpoint.json");
        if marker.try_exists()? {
            ensure!(
                marker.symlink_metadata()?.is_file()
                    && crate::http::Endpoint::read(store.home()).is_ok(),
                "Existing endpoint.json is not an Agentdrome marker. Select a separate private --home directory."
            );
            std::fs::remove_file(marker)?;
        }
        let node = store.identity(role, name)?;
        let identity = Identity::load(store.home(), &node)?;
        let public = identity.public.clone();
        let peers = store.get("paired")?.unwrap_or_default();
        let network = Network::new(node.clone(), identity, peers)?;
        let new_home = store.get::<Node>("identity")?.is_none();
        let policy = grants(new_home);
        let policy = if startup == Startup::Inventory {
            policy.cached_manifests_only()
        } else {
            policy
        };
        #[cfg(target_os = "linux")]
        let core = if crate::supervisor::maintenance() {
            ensure!(!new_home, "maintenance requires an existing installation");
            Core::maintenance(store, node)
        } else {
            Core::open(store, node, plugins()?, policy).await?
        };
        #[cfg(not(target_os = "linux"))]
        let core = Core::open(store, node, plugins()?, policy).await?;
        if let Some(identity) = network.hub_identity() {
            core.pin_hub(identity)?;
        }
        #[cfg(target_os = "linux")]
        let probes = if crate::supervisor::maintenance() {
            crate::probes::Jobs::default()
        } else {
            crate::probes::Jobs::open(core.store())
        };
        Ok(Arc::new(Self {
            #[cfg(target_os = "linux")]
            probes,
            #[cfg(target_os = "linux")]
            management: crate::management::Management::open(core.store())?,
            core,
            network,
            relay: Relay::default(),
            fleet: crate::fleet::Fleet::default(),
            opened,
            serving: AtomicBool::new(false),
            public,
        }))
    }
    pub(crate) fn mark_serving(&self) {
        self.serving.store(true, Ordering::Relaxed);
    }

    pub fn local(&self, id: &str) -> bool {
        id.is_empty() || id == self.core.node.id
    }

    pub async fn dispatch(&self, req: Request, cli: bool) -> Outcome<Value> {
        #[cfg(target_os = "linux")]
        if crate::supervisor::maintenance() && req.method != "snapshot" {
            return Err(forbidden());
        }
        // A fleet query is local to the console. Peers only expose their
        // existing public snapshot and explicitly named read capabilities.
        if req.method == "doctor" && req.params == json!({}) {
            return self.core.diagnose().await;
        }
        if req.method == "fleet" {
            if req.params != json!({}) {
                return Err(invalid());
            }
            return self.fleet.report(self).await;
        }
        self.dispatch_target(req, cli).await
    }

    pub(crate) async fn dispatch_target(&self, req: Request, cli: bool) -> Outcome<Value> {
        let target = req.params["node"].as_str().unwrap_or("").to_owned();
        // In particular, never forward conversation text to a peer even
        // when the target is an older host without this policy.
        if req.method == "invoke"
            && req.params["capability"].as_str().is_some_and(|c| {
                crate::library::OPERATIONS.contains(&c) || crate::library::MIGRATION.contains(&c)
            })
            && (!cli || !self.local(&target))
        {
            return Err(forbidden());
        }
        if !self.local(&target) {
            if self.core.node.role != Role::Hub
                || !matches!(
                    req.method.as_str(),
                    "snapshot" | "audit" | "invoke" | "confirm"
                )
            {
                return Err(forbidden());
            }
            let snapshot = req.method == "snapshot";
            // A newly enrolled hub may still have an older, paired peer.
            // Send a distinct read-only method so a pre-v0.3 peer cannot
            // interpret a Web request as a generic write or confirmation.
            #[cfg(target_os = "linux")]
            let req = if !cli
                && matches!(req.method.as_str(), "invoke" | "confirm")
                && crate::management::restrict_legacy(self)?
            {
                if req.method == "confirm" {
                    return Err(management_required());
                }
                Request::new("invoke.read.v1", req.params)
            } else {
                req
            };
            let mut result = self.network.call(&target, req, None).await?;
            if snapshot {
                if result["node"]["id"] != target {
                    return Err(Fault::new("identity_mismatch", "Node identity has changed"));
                }
                // Never proxy a peer's unvalidated operational metadata to
                // the console, including on a direct snapshot request.
                if let Some(view) = result.get_mut("service") {
                    *view = crate::fleet::service::checked(&target, view).unwrap_or(Value::Null);
                }
                result["nodes"] = json!(self.network.nodes());
            }
            return Ok(result);
        }
        if cli {
            match req.method.as_str() {
                #[cfg(target_os = "linux")]
                "catalog" => return crate::cli::catalog::handle(&self.core, req.params).await,
                #[cfg(target_os = "linux")]
                "package" => return crate::cli::packages::handle(&self.core, req.params).await,
                #[cfg(target_os = "linux")]
                "retry" => return retry::local(&self.core, req.params).await,
                "resolve" => return self.core.explain_resolution(req.params).await,
                "inspect" => {
                    let path = req.params["path"].as_str().ok_or_else(invalid)?;
                    return self.core.inspect(Path::new(path)).await;
                }
                "install" => {
                    let path = req.params["path"].as_str().ok_or_else(invalid)?;
                    let allow: Vec<String> = serde_json::from_value(req.params["allow"].clone())
                        .map_err(|_| invalid())?;
                    return Ok(json!(self.core.install(Path::new(path), &allow).await?));
                }
                "credential" => return self.native(&req).await,
                #[cfg(target_os = "linux")]
                "session-resume" => {
                    return crate::native::resume::prepare(&self.core, req.params).await;
                }
                "launch" => {
                    let app = req.params["app"].as_str().ok_or_else(invalid)?;
                    let profile = self.native(&req).await?;
                    return crate::native::launch_plan(app, profile);
                }
                #[cfg(target_os = "linux")]
                "probes" => return self.probes.handle(self, req.params).await,
                "replace" => return replace(&self.core, &req.params).await,
                _ => {}
            }
        }
        self.control(req, if cli { Origin::Cli } else { Origin::Local })
            .await
    }
    async fn control(&self, req: Request, from: Origin) -> Outcome<Value> {
        #[cfg(target_os = "linux")]
        let read_only = req.method == "invoke.read.v1"
            || matches!(from, Origin::Remote | Origin::Local)
                && matches!(req.method.as_str(), "invoke" | "confirm")
                && crate::management::restrict_legacy(self)?;
        #[cfg(not(target_os = "linux"))]
        let read_only = false;
        match req.method.as_str() {
            "snapshot" => {
                let nodes = if from != Origin::Remote {
                    self.network.nodes()
                } else {
                    vec![self.core.node.clone()]
                };
                let mut snapshot = self.core.snapshot(nodes).await;
                snapshot.host_version = Some(env!("CARGO_PKG_VERSION").to_owned());
                #[cfg(target_os = "linux")]
                if crate::supervisor::maintenance() {
                    return Ok(json!(snapshot));
                }
                crate::worker::advertise(self, &mut snapshot).await;
                if from == Origin::Remote {
                    snapshot.retain_public();
                }
                // An incoming remote snapshot reaches this branch only on a
                // node and only from its authenticated hub (see Handler).
                if from != Origin::Remote || self.core.node.role == Role::Node {
                    snapshot.service = Some(crate::fleet::service::current(
                        self.core.store().home(),
                        &self.core.node.id,
                        self.serving.load(Ordering::Relaxed),
                        self.opened.elapsed().as_secs(),
                    ));
                }
                Ok(json!(snapshot))
            }
            "audit" => Ok(
                json!({"entries":self.core.store().audit().map_err(|_|Fault::new("storage_error","Could not read log"))?}),
            ),
            "invoke" | "invoke.read.v1" if req.method == "invoke" || read_only => {
                let invoke: Invoke = serde_json::from_value(req.params).map_err(|_| invalid())?;
                if from == Origin::Remote
                    && [Some(invoke.app.as_str()), invoke.input["app"].as_str()]
                        .into_iter()
                        .flatten()
                        .filter_map(agentdrome_native_spec::lookup)
                        .any(|adapter| !adapter.allow_remote)
                {
                    return Err(forbidden());
                }
                if (invoke.capability == "account.save" && invoke.input["custody"] == "hub"
                    || invoke.capability == "account.assign" && invoke.input["action"] == "grant")
                    && let Some(ids) = invoke.input["nodes"].as_array()
                {
                    let nodes = self.network.nodes();
                    if ids
                        .iter()
                        .any(|id| !nodes.iter().any(|n| n.role == Role::Node && *id == n.id))
                    {
                        return Err(Fault::new(
                            "invalid_request",
                            "Only paired nodes may receive a hub assignment",
                        ));
                    }
                }
                let health = (invoke.capability == "telemetry.health").then(|| invoke.app.clone());
                let mut result = if read_only {
                    self.core.read_only(invoke, from).await?
                } else {
                    self.core.invoke(invoke, from).await?
                };
                if let Some(app) = health {
                    let (usage, quota) = crate::worker::sources(self).await;
                    crate::local::apply_schedule(
                        self.core.store(),
                        &mut result.result,
                        usage.contains(&app),
                        quota.contains(&app),
                    )?;
                }
                Ok(self.present(result, from))
            }
            "confirm" if read_only => Err(management_required()),
            "confirm" => {
                let c: Confirm = serde_json::from_value(req.params).map_err(|_| invalid())?;
                if !self.local(&c.node) {
                    return Err(forbidden());
                }
                // Losing a client or peer must not interrupt an approved write
                // between its first side effect and the terminal audit record.
                let core = self.core.clone();
                let result = tokio::spawn(async move { core.confirm(&c.operation_id, from).await })
                    .await
                    .map_err(|_| {
                        Fault::new(
                            "outcome_unknown",
                            "Check the node audit log before retrying",
                        )
                    })??;
                Ok(self.present(result, from))
            }
            _ => Err(forbidden()),
        }
    }
    fn present(&self, mut reply: Reply, from: Origin) -> Value {
        let home = (from != Origin::Remote).then(|| self.core.store().home());
        crate::native::format_commands(&mut reply.result, home);
        json!(reply)
    }
    pub async fn local_service(&self, invoke: &Invoke) -> Outcome<Value> {
        self.core.service(invoke, &self.core.node.id, None).await
    }
}

#[async_trait]
impl Handler for App {
    async fn handle(&self, peer: &str, req: Request, events: Events) -> Outcome<Value> {
        #[cfg(target_os = "linux")]
        if crate::supervisor::maintenance()
            && !matches!(req.method.as_str(), "snapshot" | crate::management::RPC)
        {
            return Err(forbidden());
        }
        match self.core.node.role {
            Role::Node if self.network.hub().as_deref() == Some(peer) => {
                #[cfg(target_os = "linux")]
                if req.method == crate::management::RPC {
                    return crate::management::peer(self, peer, req.params).await;
                }
                self.control(req, Origin::Remote).await
            }
            Role::Hub => {
                let cap = match req.method.as_str() {
                    "ingest.supported" | "ingest" | "ingest.v2" => {
                        return self.receive_batch(peer, req).await;
                    }
                    "offers" => "provider.offers",
                    "forward" => "gateway.forward",
                    _ => return Err(forbidden()),
                };
                let app = req.params["app"].as_str().unwrap_or("");
                if !app.is_empty() && !valid_id(app) {
                    return Err(invalid());
                }
                let invoke = Invoke::new(cap, req.params["input"].clone()).app(app);
                if cap == "gateway.forward" {
                    return self.gateway(&invoke, peer, events, None).await;
                }
                self.core.service(&invoke, peer, None).await
            }
            _ => Err(forbidden()),
        }
    }
}
