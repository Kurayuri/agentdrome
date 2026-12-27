//! The listener survives trust changes. Handshakes capture an immutable TLS
//! policy and are rechecked before registering a bidirectional session.
use crate::{
    Connection, EnrollmentHandler, Handler, Network, Peer, Trust,
    enrollment::{self, ALPN},
    identity::{SERVER_NAME, match_peer},
    wire::{Session, config},
};
use agentdrome_contracts::{Role, now};
use anyhow::{Context, Result, ensure};
use rustls::pki_types::ServerName;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::{LazyConfigAcceptor, TlsConnector};
use tokio_tungstenite::{WebSocketStream, accept_async_with_config, client_async_with_config};

pub(crate) const HANDSHAKE: Duration = Duration::from_secs(12);

pub(crate) async fn dial(peer: &Peer) -> Result<TcpStream> {
    let url = peer.dial_url()?;
    let host = url
        .host_str()
        .context("missing host")?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().context("missing port")?;
    Ok(TcpStream::connect((host, port)).await?)
}

impl Network {
    pub async fn start(
        self: &Arc<Self>,
        bind: Option<SocketAddr>,
        handler: Arc<dyn Handler>,
    ) -> Result<Option<SocketAddr>> {
        self.start_links(bind, handler, None).await
    }

    /// Only an explicitly configured hub listener may receive invitations.
    /// Client and standalone hosts keep the ordinary startup path.
    pub async fn start_with_enrollment(
        self: &Arc<Self>,
        bind: Option<SocketAddr>,
        handler: Arc<dyn Handler>,
        enrollment: Arc<dyn EnrollmentHandler>,
    ) -> Result<Option<SocketAddr>> {
        self.start_links(bind, handler, Some(enrollment)).await
    }

    async fn start_links(
        self: &Arc<Self>,
        bind: Option<SocketAddr>,
        handler: Arc<dyn Handler>,
        enrollment: Option<Arc<dyn EnrollmentHandler>>,
    ) -> Result<Option<SocketAddr>> {
        if self.me.role == Role::Hub {
            let Some(bind) = bind else { return Ok(None) };
            let introductions = enrollment
                .map(|target| {
                    self.identity
                        .introduction_server(ALPN)
                        .map(|tls| (tls, target))
                })
                .transpose()?;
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
                    let network = network.clone();
                    let handler = handler.clone();
                    let introductions = introductions.clone();
                    tokio::spawn(async move {
                        let handshake = async {
                            let start = LazyConfigAcceptor::new(Default::default(), tcp).await?;
                            if start
                                .client_hello()
                                .alpn()
                                .is_some_and(|mut protocols| protocols.any(|p| p == ALPN))
                            {
                                let (tls, target) = introductions.context("enrollment disabled")?;
                                let stream = start.into_stream(tls).await?;
                                enrollment::receive(&network.identity, stream, target).await?;
                                return Ok::<_, anyhow::Error>(None);
                            }
                            let trust = network.trust();
                            let tls = trust.server.clone().context("no authorized peers")?;
                            let stream = start.into_stream(tls).await?;
                            let peer =
                                match_peer(stream.get_ref().1.peer_certificates(), &trust.peers)?;
                            let id = peer.identity.id.clone();
                            let socket = accept_async_with_config(stream, Some(config())).await?;
                            Ok(Some((trust, id, socket)))
                        };
                        if let Ok(Ok(Some((trust, peer, socket)))) =
                            timeout(HANDSHAKE, handshake).await
                        {
                            drop(permit);
                            network.run(socket, &peer, &trust, handler).await;
                        }
                    });
                }
            });
            return Ok(Some(addr));
        }
        ensure!(bind.is_none(), "only a hub listens for peers");
        if self.me.role == Role::Node {
            let network = self.clone();
            tokio::spawn(async move { network.connect_loop(handler).await });
        }
        Ok(None)
    }

    fn trust(&self) -> Arc<Trust> {
        self.state.lock().unwrap().trust.clone()
    }

    async fn connect_loop(&self, handler: Arc<dyn Handler>) {
        let mut change = self.changed.subscribe();
        loop {
            change.borrow_and_update();
            let trust = self.trust();
            let connect = async {
                let (Some(hub), Some(connector)) = (trust.peers.first(), trust.connector.as_ref())
                else {
                    return std::future::pending::<()>().await;
                };
                let mut delay = 1;
                loop {
                    if let Ok(Ok(socket)) = timeout(HANDSHAKE, connect_hub(hub, connector)).await {
                        delay = 1;
                        self.run(socket, &hub.identity.id, &trust, handler.clone())
                            .await;
                    }
                    sleep(Duration::from_secs(delay)).await;
                    delay = (delay * 2).min(30);
                }
            };
            // Changes interrupt an unpaired wait, DNS, TLS, an active session
            // or a long reconnect backoff. No old dial continues in parallel.
            tokio::select! {
                biased;
                _ = change.changed() => {}
                _ = connect => {}
            }
        }
    }

    async fn run<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        socket: WebSocketStream<S>,
        peer: &str,
        trust: &Arc<Trust>,
        handler: Arc<dyn Handler>,
    ) {
        let mut session = Session::new();
        let channel = session.channel();
        {
            let mut state = self.state.lock().unwrap();
            // Checking the snapshot identity also rejects an ABA change in
            // which a peer was removed and then restored during its handshake.
            if !Arc::ptr_eq(&state.trust, trust) || state.active(peer).is_some() {
                return;
            }
            state.connections.insert(
                peer.into(),
                Connection {
                    last_seen: now(),
                    channel: Some(channel.clone()),
                },
            );
        }
        tokio::select! {
            biased;
            _ = channel.revoked() => {}
            _ = session.run(socket, peer, handler) => {}
        }
        let mut state = self.state.lock().unwrap();
        if let Some(current) = state.connections.get_mut(peer)
            && current
                .channel
                .as_ref()
                .is_some_and(|ch| ch.session == channel.session)
        {
            current.last_seen = channel.last_seen();
            current.channel = None;
        }
    }
}

async fn connect_hub(
    hub: &Peer,
    connector: &TlsConnector,
) -> Result<WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>> {
    let tcp = dial(hub).await?;
    let tls = connector
        .connect(ServerName::try_from(SERVER_NAME)?, tcp)
        .await?;
    match_peer(
        tls.get_ref().1.peer_certificates(),
        std::slice::from_ref(hub),
    )?;
    let endpoint = hub.endpoint.as_deref().context("missing endpoint")?;
    let (socket, _) = client_async_with_config(endpoint, tls, Some(config())).await?;
    Ok(socket)
}
