//! Pair by exchanging public certificates over a user-chosen trusted channel.
//! A node never gives its private key to a hub, even during enrollment.
use agentdrome_contracts::{Node, PROTOCOL, Role};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path, sync::Arc};
use url::Url;
use uuid::Uuid;

pub(crate) const SERVER_NAME: &str = "agentdrome.local";
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct PublicIdentity {
    pub protocol: u16,
    pub id: String,
    pub name: String,
    pub certificate: String,
}
impl PublicIdentity {
    pub fn fingerprint(&self) -> Result<String> {
        Ok(hex::encode(Sha256::digest(self.der()?)))
    }
    fn der(&self) -> Result<CertificateDer<'static>> {
        Ok(CertificateDer::from(STANDARD.decode(&self.certificate)?))
    }
    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.protocol == PROTOCOL && Uuid::parse_str(&self.id)?.to_string() == self.id,
            "invalid peer identity"
        );
        ensure!(
            self.name.len() <= 96
                && !self.name.is_empty()
                && !self.name.chars().any(char::is_control),
            "invalid peer name"
        );
        ensure!(self.certificate.len() < 32768, "peer certificate too large");
        RootCertStore::empty().add(self.der()?)?;
        Ok(())
    }
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Peer {
    pub identity: PublicIdentity,
    /// Only a node has a dial target. Hubs accept incoming connections.
    pub endpoint: Option<String>,
}

impl Peer {
    /// A durable queue destination remains stable across connections and
    /// address changes, but never across a change of certificate.
    pub fn destination(&self) -> Result<String> {
        Ok(format!(
            "{}:{}",
            self.identity.id,
            self.identity.fingerprint()?
        ))
    }

    pub(crate) fn dial_url(&self) -> Result<Url> {
        let address = self.endpoint.as_deref().context("hub URL is required")?;
        check_endpoint(address)
    }
}

pub fn check_endpoint(address: &str) -> Result<Url> {
    let url = Url::parse(address)?;
    ensure!(
        address.len() <= 2048
                && !address.chars().any(|c| c.is_whitespace() || c.is_control())
                && url.scheme() == "wss"
                && url.host().is_some()
                && url.port() != Some(0)
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == "/"
                // Reject URLs with normalized-away paths and empty userinfo.
                && address.split_once("://").is_some_and(|(_, authority)| {
                    !authority.strip_suffix('/').unwrap_or(authority).contains(['/', '\\', '@'])
                }),
        "expected wss://host:port"
    );
    Ok(url)
}

#[derive(Serialize, Deserialize)]
struct Material {
    certificate: String,
    private_key: String,
}

pub struct Identity {
    pub public: PublicIdentity,
    key: PrivateKeyDer<'static>,
}

impl Identity {
    pub fn load(home: &Path, node: &Node) -> Result<Self> {
        let path = home.join("tls-identity.json");
        if !path.try_exists()? {
            let pair = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_owned()])?;
            let material = Material {
                certificate: STANDARD.encode(pair.cert.der()),
                private_key: STANDARD.encode(pair.key_pair.serialize_der()),
            };
            let mut temp = tempfile::NamedTempFile::new_in(home)?;
            temp.write_all(&serde_json::to_vec(&material)?)?;
            temp.as_file().sync_all()?;
            temp.persist_noclobber(&path)?;
        }
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() < 65536,
            "invalid TLS identity file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "TLS identity must be private"
            );
        }
        let material: Material = serde_json::from_slice(&fs::read(path)?)?;
        Ok(Self {
            public: PublicIdentity {
                protocol: PROTOCOL,
                id: node.id.clone(),
                name: node.name.clone(),
                certificate: material.certificate,
            },
            key: PrivatePkcs8KeyDer::from(STANDARD.decode(material.private_key)?).into(),
        })
    }
    pub(crate) fn server(&self, peers: &[Peer]) -> Result<Arc<ServerConfig>> {
        let mut roots = RootCertStore::empty();
        for peer in peers {
            roots.add(peer.identity.der()?)?;
        }
        let verifier = WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )
        .build()?;
        Ok(Arc::new(
            ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![self.public.der()?], self.key.clone_key())?,
        ))
    }
    pub(crate) fn client(&self, hub: &Peer) -> Result<Arc<ClientConfig>> {
        let mut roots = RootCertStore::empty();
        roots.add(hub.identity.der()?)?;
        Ok(Arc::new(
            ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![self.public.der()?], self.key.clone_key())?,
        ))
    }

    /// The first leg of enrollment carries public identities only. No RPC
    /// protocol is exposed until a *separate* paired mTLS connection exists.
    pub(crate) fn introduction_server(&self, alpn: &[u8]) -> Result<Arc<ServerConfig>> {
        let mut config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![self.public.der()?], self.key.clone_key())?;
        config.alpn_protocols = vec![alpn.to_vec()];
        Ok(Arc::new(config))
    }

    pub(crate) fn introduction_client(hub: &Peer, alpn: &[u8]) -> Result<Arc<ClientConfig>> {
        let mut roots = RootCertStore::empty();
        roots.add(hub.identity.der()?)?;
        let mut config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![alpn.to_vec()];
        Ok(Arc::new(config))
    }
}

pub fn check_peers(me: &PublicIdentity, role: Role, peers: &[Peer]) -> Result<()> {
    ensure!(
        role != Role::Node || peers.len() <= 1,
        "a node can connect to one hub at a time"
    );
    let mut ids = std::collections::HashSet::from([me.id.clone()]);
    let mut certs = std::collections::HashSet::from([me.fingerprint()?]);
    for peer in peers {
        peer.identity.verify()?;
        ensure!(
            ids.insert(peer.identity.id.clone()) && certs.insert(peer.identity.fingerprint()?),
            "duplicate local or remote identity"
        );
        match role {
            Role::Hub => ensure!(
                peer.endpoint.is_none(),
                "a hub accepts incoming connections only"
            ),
            Role::Node => {
                peer.dial_url()?;
            }
            Role::Standalone => anyhow::bail!("pairing requires node or hub mode"),
        }
    }
    Ok(())
}
pub(crate) fn match_peer<'a>(
    certificates: Option<&[CertificateDer<'_>]>,
    peers: &'a [Peer],
) -> Result<&'a Peer> {
    let cert = certificates
        .and_then(|v| v.first())
        .context("missing peer certificate")?;
    let pinned = STANDARD.encode(cert);
    peers
        .iter()
        .find(|p| p.identity.certificate == pinned)
        .context("certificate is not paired")
}
