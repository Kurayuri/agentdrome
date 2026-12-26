//! Authenticated peer links, deliberately independent of the application RPCs.
mod identity;
mod wire;
pub use identity::{Identity, Peer, PublicIdentity, check_peers};
pub use wire::Events;

use agentdrome_contracts::{Fault, Node, Outcome, Role, now};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use identity::{SERVER_NAME, match_peer};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::{WebSocketStream, accept_async_with_config, client_async_with_config};
use wire::{Channel, Session, config, offline};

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
pub struct Network {
    me: Node,
    identity: Identity,
    peers: Vec<Peer>,
    connections: Mutex<HashMap<String, Connection>>,
}
impl Network {
    pub fn new(me: Node, identity: Identity, peers: Vec<Peer>) -> Result<Arc<Self>> {
        ensure!(identity.public.id == me.id, "identity mismatch");
        check_peers(&identity.public, me.role, &peers)?;
        Ok(Arc::new(Self {
            me,
            identity,
            peers,
            connections: Mutex::new(HashMap::new()),
        }))
    }
    pub fn nodes(&self) -> Vec<Node> {
        let mut me = self.me.clone();
        me.last_seen = now();
        let mut nodes = vec![me];
        let links = self.connections.lock().unwrap();
        for peer in &self.peers {
            let connection = links.get(&peer.identity.id);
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
    pub fn hub(&self) -> Option<&str> {
        self.peers
            .first()
            .filter(|_| self.me.role == Role::Node)
            .map(|p| p.identity.id.as_str())
    }
    /// Stable across reconnects and endpoint changes. Replacing the paired
    /// certificate creates a new destination even if its node ID is reused.
    pub fn hub_identity(&self) -> Option<String> {
        let id = self.hub()?;
        let fingerprint = self.peers.first()?.identity.fingerprint().ok()?;
        Some(format!("{id}:{fingerprint}"))
    }

    /// Local connection generation. Grants synchronized in one session must
    /// never silently carry forward to a subsequent connection.
    pub fn session_id(&self, peer: &str) -> Option<String> {
        self.connections
            .lock()
            .unwrap()
            .get(peer)?
            .channel
            .as_ref()
            .filter(|channel| channel.is_open())
            .map(|channel| channel.session.to_string())
    }
    pub async fn call(&self, id: &str, request: Request, events: Option<Events>) -> Outcome<Value> {
        if id == self.me.id {
            return Err(Fault::new(
                "bad_peer",
                "Local calls do not use the peer link",
            ));
        }
        let channel = self
            .connections
            .lock()
            .unwrap()
            .get(id)
            .and_then(|s| s.channel.clone())
            .ok_or_else(offline)?;
        channel.call(request, events).await
    }
    pub async fn start(
        self: &Arc<Self>,
        bind: Option<SocketAddr>,
        handler: Arc<dyn Handler>,
    ) -> Result<Option<SocketAddr>> {
        if self.me.role == Role::Hub {
            let Some(bind) = bind else { return Ok(None) };
            ensure!(
                !self.peers.is_empty(),
                "pair at least one node before enabling the peer listener"
            );
            let acceptor = TlsAcceptor::from(self.identity.server(&self.peers)?);
            let listener = TcpListener::bind(bind).await?;
            let addr = listener.local_addr()?;
            let network = self.clone();
            tokio::spawn(async move {
                let limit = Arc::new(Semaphore::new(32));
                loop {
                    let Ok((tcp, _)) = listener.accept().await else {
                        sleep(Duration::from_millis(500)).await;
                        continue;
                    };
                    let Ok(permit) = limit.clone().try_acquire_owned() else {
                        continue;
                    };
                    let acceptor = acceptor.clone();
                    let network = network.clone();
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let handshake = async {
                            let tls = acceptor.accept(tcp).await?;
                            let peer =
                                match_peer(tls.get_ref().1.peer_certificates(), &network.peers)?;
                            let socket = accept_async_with_config(tls, Some(config())).await?;
                            Ok::<_, anyhow::Error>((peer.identity.id.clone(), socket))
                        };
                        if let Ok(Ok((peer, socket))) =
                            timeout(Duration::from_secs(12), handshake).await
                        {
                            drop(permit);
                            network.run(socket, &peer, handler).await;
                        }
                    });
                }
            });
            return Ok(Some(addr));
        }
        ensure!(bind.is_none(), "only a hub listens for peers");
        if self.me.role == Role::Node && !self.peers.is_empty() {
            let network = self.clone();
            let connector = TlsConnector::from(self.identity.client(&self.peers[0])?);
            tokio::spawn(async move {
                let hub = &network.peers[0];
                let endpoint = hub.endpoint.as_deref().expect("checked when pairing");
                let url = url::Url::parse(endpoint).expect("checked when pairing");
                let host = url.host_str().unwrap().trim_matches(['[', ']']);
                let port = url.port_or_known_default().unwrap();
                let mut delay = 1;
                loop {
                    let connect = async {
                        let tcp = TcpStream::connect((host, port)).await?;
                        let tls = connector
                            .connect(ServerName::try_from(SERVER_NAME)?, tcp)
                            .await?;
                        match_peer(tls.get_ref().1.peer_certificates(), &network.peers)?;
                        let (socket, _) =
                            client_async_with_config(endpoint, tls, Some(config())).await?;
                        Ok::<_, anyhow::Error>(socket)
                    };
                    if let Ok(Ok(socket)) = timeout(Duration::from_secs(12), connect).await {
                        delay = 1;
                        network.run(socket, &hub.identity.id, handler.clone()).await;
                    }
                    sleep(Duration::from_secs(delay)).await;
                    delay = (delay * 2).min(30);
                }
            });
        }
        Ok(None)
    }
    async fn run<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        socket: WebSocketStream<S>,
        peer: &str,
        handler: Arc<dyn Handler>,
    ) {
        let mut session = Session::new();
        {
            let mut links = self.connections.lock().unwrap();
            if links.get(peer).is_some_and(|s| s.channel.is_some()) {
                return;
            }
            links.insert(
                peer.into(),
                Connection {
                    last_seen: now(),
                    channel: Some(session.channel()),
                },
            );
        }
        session.run(socket, peer, handler).await;
        let finished = session.channel();
        let mut links = self.connections.lock().unwrap();
        if let Some(current) = links.get_mut(peer)
            && current
                .channel
                .as_ref()
                .is_some_and(|ch| ch.session == finished.session)
        {
            current.last_seen = finished.last_seen();
            current.channel = None;
        }
    }
}
