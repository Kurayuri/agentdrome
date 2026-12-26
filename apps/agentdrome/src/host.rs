//! Composition root. Only the distribution chooses bundled plugins and
//! privileged workflows. Neither the kernel nor the UI imports a plugin.
mod ingest;
use crate::{
    distribution::{LEDGER, LEDGER_OPTIONAL, PRICING, grants, plugins},
    relay::Relay,
};
use agentdrome_contracts::*;
use agentdrome_core::{Core, Origin, Store};
use agentdrome_transport::{
    Events, Handler, Identity, Network, Peer, PublicIdentity, Request, check_peers,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub struct App {
    pub core: Arc<Core>,
    pub network: Arc<Network>,
    pub relay: Relay,
    pub public: PublicIdentity,
    pub fleet: crate::fleet::Fleet,
}
pub fn invalid() -> Fault {
    Fault::new("invalid_request", "Invalid request parameters")
}
fn forbidden() -> Fault {
    Fault::new("forbidden", "Operation is unavailable to this principal")
}

impl App {
    pub async fn open(dir: &Path, role: Option<Role>, name: Option<&str>) -> Result<Arc<Self>> {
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
        let core = Core::open(store, node, plugins()?, grants(new_home)).await?;
        if let Some(identity) = network.hub_identity() {
            core.pin_hub(identity)?;
        }
        Ok(Arc::new(Self {
            core,
            network,
            relay: Relay::default(),
            fleet: crate::fleet::Fleet::default(),
            public,
        }))
    }
    pub fn pair(&self, peer: Option<Peer>, unpair: Option<&str>) -> Result<Value> {
        let mut peers: Vec<Peer> = self.core.store().get("paired")?.unwrap_or_default();
        if let Some(id) = unpair {
            let len = peers.len();
            peers.retain(|p| p.identity.id != id);
            ensure!(peers.len() < len, "unknown paired node");
        }
        if let Some(peer) = peer {
            peers.push(peer)
        }
        check_peers(&self.public, self.core.node.role, &peers)?;
        if self.core.node.role == Role::Hub {
            // Account assignments name a node UUID. A different certificate
            // must never inherit that UUID's grants after an unpair/re-pair.
            let mut pins: BTreeMap<String, String> =
                self.core.store().get("node_pins")?.unwrap_or_default();
            for paired in &peers {
                let id = &paired.identity.id;
                let pin = paired.identity.fingerprint()?;
                ensure!(
                    pins.get(id).is_none_or(|previous| previous == &pin),
                    "The node certificate changed. Pair a new node identity and assign access explicitly."
                );
                pins.insert(id.clone(), pin);
            }
            self.core.store().set("node_pins", &pins)?;
        }
        self.core.store().set("paired", &peers)?;
        Ok(json!({"peers":peers.iter().map(|p|&p.identity.id).collect::<Vec<_>>()}))
    }
    pub fn local(&self, id: &str) -> bool {
        id.is_empty() || id == self.core.node.id
    }

    pub async fn dispatch(&self, req: Request, cli: bool) -> Outcome<Value> {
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
            let mut result = self.network.call(&target, req, None).await?;
            if snapshot {
                if result["node"]["id"] != target {
                    return Err(Fault::new("identity_mismatch", "Node identity has changed"));
                }
                result["nodes"] = json!(self.network.nodes());
            }
            return Ok(result);
        }
        if cli {
            match req.method.as_str() {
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
                "launch" => {
                    let app = req.params["app"].as_str().ok_or_else(invalid)?;
                    let profile = self.native(&req).await?;
                    return crate::native::launch_plan(app, profile);
                }
                "replace" => return self.replace(&req.params).await,
                _ => {}
            }
        }
        self.control(req, if cli { Origin::Cli } else { Origin::Local })
            .await
    }
    async fn control(&self, req: Request, from: Origin) -> Outcome<Value> {
        match req.method.as_str() {
            "snapshot" => {
                let nodes = if from != Origin::Remote {
                    self.network.nodes()
                } else {
                    vec![self.core.node.clone()]
                };
                let mut snapshot = self.core.snapshot(nodes).await;
                crate::worker::advertise(self, &mut snapshot).await;
                if from == Origin::Remote {
                    snapshot.retain_public();
                }
                Ok(json!(snapshot))
            }
            "audit" => Ok(
                json!({"entries":self.core.store().audit().map_err(|_|Fault::new("storage_error","Could not read log"))?}),
            ),
            "invoke" => {
                let invoke: Invoke = serde_json::from_value(req.params).map_err(|_| invalid())?;
                if invoke.capability == "account.save"
                    && invoke.input["custody"] == "hub"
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
                let mut result = self.core.invoke(invoke, from).await?;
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
            "confirm" => {
                let c: Confirm = serde_json::from_value(req.params).map_err(|_| invalid())?;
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
        match self.core.node.role {
            Role::Node if self.network.hub() == Some(peer) => {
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
                    return self.gateway(&invoke, peer, events).await;
                }
                self.core.service(&invoke, peer, None).await
            }
            _ => Err(forbidden()),
        }
    }
}

impl App {
    async fn replace(&self, input: &Value) -> Outcome<Value> {
        let from = input["from"].as_str().ok_or_else(invalid)?;
        let to = input["to"].as_str().ok_or_else(invalid)?;
        let (group, optional, export, restore) =
            match input["group"].as_str().unwrap_or("telemetry") {
                "telemetry" => (
                    LEDGER,
                    LEDGER_OPTIONAL,
                    "telemetry.export",
                    "telemetry.restore",
                ),
                "pricing" => (PRICING, &[][..], "pricing.export", "pricing.restore"),
                _ => return Err(invalid()),
            };
        self.core
            .transfer(agentdrome_core::Transfer {
                from,
                to,
                group,
                optional,
                export,
                restore,
                expect: input["expect"].as_str(),
                apply: input["apply"] == true,
                overwrite: input["overwrite"] == true,
            })
            .await
    }
}
