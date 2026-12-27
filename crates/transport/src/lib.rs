//! Authenticated peer links, deliberately independent of the application RPCs.
mod enrollment;
mod identity;
mod links;
#[cfg(test)]
mod tests;
mod wire;

pub use enrollment::{EnrollmentAction, EnrollmentHandler, EnrollmentRequest, EnrollmentStatus};
pub use identity::{Identity, Peer, PublicIdentity, check_endpoint, check_peers};
pub use wire::{Delivery, Events};

use agentdrome_contracts::{Fault, Node, Outcome, Role, now};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_rustls::TlsConnector;
use wire::{Channel, offline};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub method: String,
    pub params: Value,
}
impl Request {
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            method: method.into(),
            params,
        }
    }
}
#[async_trait]
pub trait Handler: Send + Sync + 'static {
    async fn handle(
        &self,
        authenticated_peer: &str,
        request: Request,
        events: Events,
    ) -> Outcome<Value>;
}

struct Connection {
    last_seen: i64,
    channel: Option<Channel>,
}

/// Built and validated in full before the caller durably publishes the change.
struct Trust {
    peers: Vec<Peer>,
    server: Option<Arc<ServerConfig>>,
    connector: Option<TlsConnector>,
}

impl Trust {
    fn new(identity: &Identity, role: Role, peers: Vec<Peer>) -> Result<Arc<Self>> {
        check_peers(&identity.public, role, &peers)?;
        let server = (role == Role::Hub && !peers.is_empty())
            .then(|| identity.server(&peers))
            .transpose()?;
        let connector = (role == Role::Node && !peers.is_empty())
            .then(|| identity.client(&peers[0]))
            .transpose()?
            .map(TlsConnector::from);
        Ok(Arc::new(Self {
            peers,
            server,
            connector,
        }))
    }
}

struct State {
    trust: Arc<Trust>,
    connections: HashMap<String, Connection>,
}

impl State {
    fn active(&self, id: &str) -> Option<&Channel> {
        self.connections
            .get(id)?
            .channel
            .as_ref()
            .filter(|ch| ch.is_open())
    }
}

/// An authenticated recipient and a single live connection to that recipient.
/// A durable batch may be retried on a *future* connection to the same
/// destination. An already admitted send may not switch connections.
pub struct HubSession {
    pub id: String,
    pub destination: String,
    pub session_id: String,
}

pub struct Network {
    me: Node,
    identity: Identity,
    state: Mutex<State>,
    changed: watch::Sender<()>,
}

impl Network {
    pub fn new(me: Node, identity: Identity, peers: Vec<Peer>) -> Result<Arc<Self>> {
        ensure!(identity.public.id == me.id, "identity mismatch");
        let trust = Trust::new(&identity, me.role, peers)?;
        Ok(Arc::new(Self {
            me,
            identity,
            state: Mutex::new(State {
                trust,
                connections: HashMap::new(),
            }),
            changed: watch::channel(()).0,
        }))
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.state.lock().unwrap().trust.peers.clone()
    }

    pub fn replace_peers(&self, peers: Vec<Peer>) -> Result<()> {
        self.replace_peers_with(peers, || Ok(()))
    }

    /// Prepare TLS and validate before persisting. The synchronous callback
    /// must not re-enter Network. A failed commit keeps all old links intact.
    /// The caller serializes read-modify-write edits to its durable peer list.
    pub fn replace_peers_with(
        &self,
        peers: Vec<Peer>,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let candidate = Trust::new(&self.identity, self.me.role, peers)?;
        let mut state = self.state.lock().unwrap();
        commit()?;
        if state.trust.peers == candidate.peers {
            return Ok(());
        }
        let previous = std::mem::replace(&mut state.trust, candidate.clone());
        // Revoke before making the new trust snapshot visible. A removed
        // peer that is later added again must authenticate a new session.
        state.connections.retain(|id, connection| {
            let keep = previous
                .peers
                .iter()
                .find(|p| p.identity.id == *id)
                .is_some_and(|old| candidate.peers.contains(old));
            if !keep && let Some(channel) = &connection.channel {
                channel.revoke();
            }
            keep
        });
        self.changed.send_replace(());
        Ok(())
    }

    pub fn nodes(&self) -> Vec<Node> {
        let mut me = self.me.clone();
        me.last_seen = now();
        let mut nodes = vec![me];
        let state = self.state.lock().unwrap();
        for peer in &state.trust.peers {
            let connection = state.connections.get(&peer.identity.id);
            let channel = connection.and_then(|s| s.channel.as_ref());
            let online = channel.is_some_and(Channel::is_open);
            nodes.push(Node {
                id: peer.identity.id.clone(),
                name: peer.identity.name.clone(),
                role: if self.me.role == Role::Node {
                    Role::Hub
                } else {
                    Role::Node
                },
                online,
                last_seen: channel
                    .map_or_else(|| connection.map_or(0, |s| s.last_seen), Channel::last_seen),
            });
        }
        nodes
    }

    fn paired_hub<'a>(&self, state: &'a State) -> Option<&'a Peer> {
        state
            .trust
            .peers
            .first()
            .filter(|_| self.me.role == Role::Node)
    }

    pub fn hub(&self) -> Option<String> {
        self.paired_hub(&self.state.lock().unwrap())
            .map(|p| p.identity.id.clone())
    }

    pub fn hub_identity(&self) -> Option<String> {
        self.paired_hub(&self.state.lock().unwrap())?
            .destination()
            .ok()
    }

    pub fn hub_session(&self) -> Option<HubSession> {
        let state = self.state.lock().unwrap();
        let peer = self.paired_hub(&state)?;
        let channel = state.active(&peer.identity.id)?;
        Some(HubSession {
            id: peer.identity.id.clone(),
            destination: peer.destination().ok()?,
            session_id: channel.session.to_string(),
        })
    }

    /// Local connection generation. Grants synchronized in one session must
    /// never silently carry forward to a subsequent connection.
    pub fn session_id(&self, peer: &str) -> Option<String> {
        Some(self.state.lock().unwrap().active(peer)?.session.to_string())
    }

    fn channel(&self, id: &str) -> Outcome<Channel> {
        if id == self.me.id {
            return Err(Fault::new(
                "bad_peer",
                "Local calls do not use the peer link",
            ));
        }
        self.state
            .lock()
            .unwrap()
            .active(id)
            .cloned()
            .ok_or_else(offline)
    }

    pub async fn call(&self, id: &str, request: Request, events: Option<Events>) -> Outcome<Value> {
        self.channel(id)?.call(request, events).await
    }

    /// Fail closed if the exact session that admitted this operation has
    /// ended. This includes reconnecting with the same certificate.
    pub async fn call_session(
        &self,
        id: &str,
        session_id: &str,
        request: Request,
        events: Option<Events>,
    ) -> Outcome<Value> {
        let channel = self.channel(id)?;
        if channel.session.to_string() != session_id {
            return Err(offline());
        }
        channel.call(request, events).await
    }
}
