//! One enrollment request per connection, on an explicit ALPN. The node
//! authenticates the hub before sending its public identity. A nested mTLS
//! handshake then proves possession of that identity's key without admitting
//! the new peer into the RPC trust set, even temporarily.
use crate::{
    Identity, Network, Peer, PublicIdentity, check_peers,
    identity::{SERVER_NAME, match_peer},
    links::{HANDSHAKE, dial},
};
use agentdrome_contracts::{Role, valid_id};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector, server::TlsStream};

pub(crate) const ALPN: &[u8] = b"agentdrome-pair-v1";
const MAX_MESSAGE: usize = 48 * 1024;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentAction {
    Apply,
    Status,
    Ack,
    Cancel,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentRequest {
    pub invite: String,
    pub action: EnrollmentAction,
    pub scopes: Vec<String>,
}

impl EnrollmentRequest {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.invite.len() == 64
                && self
                    .invite
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid invitation"
        );
        ensure!(self.scopes.len() <= 128, "too many enrollment scopes");
        let mut unique = HashSet::new();
        for scope in &self.scopes {
            ensure!(
                unique.insert(scope)
                    && matches!(scope.split(':').count(), 1 | 3)
                    && scope.split(':').all(valid_id),
                "invalid enrollment scope"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentStatus {
    Pending,
    Approved,
    /// The verified node acknowledged approval and the hub committed trust.
    Completed,
    Busy,
    Rejected,
    Expired,
    Cancelled,
}

/// Only a proof of possession is supplied by the transport. The host must
/// independently validate the short-lived invitation, requested delegation,
/// action and lifecycle against the bound identity on *every* request.
#[async_trait]
pub trait EnrollmentHandler: Send + Sync + 'static {
    async fn enroll(&self, node: PublicIdentity, request: EnrollmentRequest) -> EnrollmentStatus;
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Introduction {
    node: PublicIdentity,
    hub_id: String,
    hub_name: String,
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    ensure!(data.len() <= MAX_MESSAGE, "enrollment message too large");
    stream.write_u32(data.len() as u32).await?;
    stream.write_all(&data).await?;
    stream.flush().await?;
    Ok(())
}

async fn read<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    let len = stream.read_u32().await? as usize;
    ensure!((1..=MAX_MESSAGE).contains(&len), "invalid enrollment size");
    let mut data = vec![0; len];
    stream.read_exact(&mut data).await?;
    // Do not propagate deserialization details containing submitted values.
    serde_json::from_slice(&data).map_err(|_| anyhow::anyhow!("invalid enrollment message"))
}

pub(crate) async fn receive(
    identity: &Identity,
    mut stream: TlsStream<TcpStream>,
    handler: Arc<dyn EnrollmentHandler>,
) -> Result<()> {
    ensure!(
        stream.get_ref().1.alpn_protocol() == Some(ALPN),
        "incorrect protocol"
    );
    let hello: Introduction = read(&mut stream).await?;
    ensure!(
        hello.hub_id == identity.public.id && hello.hub_name == identity.public.name,
        "invited hub identity changed"
    );
    let peer = Peer {
        identity: hello.node,
        endpoint: None,
    };
    let peers = std::slice::from_ref(&peer);
    check_peers(&identity.public, Role::Hub, peers)?;
    // This trust set is private to one handshake. It is never installed on
    // the normal listener, which still requires a separately approved peer.
    let mut private = TlsAcceptor::from(identity.server(peers)?)
        .accept(stream)
        .await?;
    match_peer(private.get_ref().1.peer_certificates(), peers)?;
    let request: EnrollmentRequest = read(&mut private).await?;
    request.validate()?;
    let result = handler.enroll(peer.identity, request).await;
    send(&mut private, &result).await
}

impl Network {
    /// Submit a bounded enrollment message to a reviewed, pinned hub. No
    /// automatic retry or state change occurs on loss of the response.
    pub async fn enroll(&self, hub: &Peer, request: EnrollmentRequest) -> Result<EnrollmentStatus> {
        ensure!(self.me.role == Role::Node, "only a node can enroll");
        let peers = std::slice::from_ref(hub);
        check_peers(&self.identity.public, Role::Node, peers)?;
        request.validate()?;
        let exchange = async {
            let connector = TlsConnector::from(Identity::introduction_client(hub, ALPN)?);
            let name = ServerName::try_from(SERVER_NAME)?;
            let mut stream = connector.connect(name.clone(), dial(hub).await?).await?;
            ensure!(
                stream.get_ref().1.alpn_protocol() == Some(ALPN),
                "enrollment unavailable"
            );
            match_peer(stream.get_ref().1.peer_certificates(), peers)?;
            send(
                &mut stream,
                &Introduction {
                    node: self.identity.public.clone(),
                    hub_id: hub.identity.id.clone(),
                    hub_name: hub.identity.name.clone(),
                },
            )
            .await?;
            let connector = TlsConnector::from(self.identity.client(hub)?);
            let mut private = connector.connect(name, stream).await?;
            match_peer(private.get_ref().1.peer_certificates(), peers)?;
            send(&mut private, &request).await?;
            read(&mut private).await
        };
        timeout(HANDSHAKE, exchange)
            .await
            .context("enrollment timed out")?
    }
}
