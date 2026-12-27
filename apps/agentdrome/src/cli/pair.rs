//! Pairing is an offline, local CLI operation. A review binds the exact peer,
//! dial address, local identity, and trust state without contacting a peer.
use crate::host::App;
use agentdrome_contracts::{Audit, Role, now};
use agentdrome_transport::{Peer, PublicIdentity, check_peers};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(super) enum PairCommand {
    /// Write only the public identity to a new file
    Export {
        file: PathBuf,
    },
    /// Verify a peer and preview the proposed pairing without modifying trust
    Review {
        file: PathBuf,
        /// SHA-256 certificate fingerprint received separately from the owner
        #[arg(long)]
        fingerprint: String,
        /// Only a node dials a hub, via wss://host:port
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// Trust a peer's public identity. Only nodes specify --endpoint wss://host:port
    Add {
        file: PathBuf,
        #[arg(long)]
        endpoint: Option<String>,
        /// Verify the SHA-256 certificate fingerprint received from the owner
        #[arg(long)]
        fingerprint: Option<String>,
        /// Require the exact plan_sha256 from a prior pair review
        #[arg(long, requires = "fingerprint")]
        expect: Option<String>,
    },
    Remove {
        id: String,
    },
    List,
}

fn candidate(file: &Path, endpoint: Option<String>, expected: Option<&str>) -> Result<Peer> {
    // Reject special files and oversized input before parsing a public identity.
    let limit = 64 * 1024;
    let meta = fs::metadata(file)?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "Expected a public identity file"
    );
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Public identity is too large");
    let identity: PublicIdentity =
        serde_json::from_slice(&bytes).context("Invalid public identity")?;
    identity.verify()?;
    let actual = identity.fingerprint()?;
    ensure!(
        expected.is_none_or(|pin| pin.eq_ignore_ascii_case(&actual)),
        "Peer certificate fingerprint mismatch"
    );
    Ok(Peer { identity, endpoint })
}

impl PairCommand {
    pub async fn run(self, dir: &Path) -> Result<Value> {
        let app = App::open(dir, None, None)
            .await
            .context("pairing requires a stopped host")?;
        match self {
            Self::Export { file } => {
                let mut out = fs::File::create_new(&file)?;
                out.write_all(&serde_json::to_vec_pretty(&app.public)?)?;
                out.sync_all()?;
                Ok(json!({"id":app.public.id,"file":file,"fingerprint":app.public.fingerprint()?}))
            }
            Self::List => Ok(json!(app.network.nodes())),
            Self::Review {
                file,
                endpoint,
                fingerprint,
            } => {
                let peer = candidate(&file, endpoint, Some(&fingerprint))?;
                change(&app, Change::Add(peer), false, None)
            }
            Self::Add {
                file,
                endpoint,
                fingerprint,
                expect,
            } => {
                let peer = candidate(&file, endpoint, fingerprint.as_deref())?;
                change(&app, Change::Add(peer), true, expect.as_deref())
            }
            Self::Remove { id } => change(&app, Change::Remove(id), true, None),
        }
    }
}

enum Change {
    Add(Peer),
    Remove(String),
}

fn change(app: &App, change: Change, apply: bool, expected: Option<&str>) -> Result<Value> {
    let store = app.core.store();
    let mut peers: Vec<Peer> = store.get("paired")?.unwrap_or_default();
    let mut pins: BTreeMap<String, String> = store.get("node_pins")?.unwrap_or_default();
    let role = app.core.node.role;
    let prior = peers.len();
    let (action, peer) = match change {
        Change::Remove(id) => {
            let idx = peers
                .iter()
                .position(|p| p.identity.id == id)
                .context("unknown paired node")?;
            ("pair.remove", peers.remove(idx))
        }
        Change::Add(peer) => {
            peers.push(peer.clone());
            ("pair.add", peer)
        }
    };
    check_peers(&app.public, role, &peers)?;
    let plan = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            "pair.v1",
            &app.public,
            role,
            action,
            &peer,
            &peers,
            &pins
        ))?)
    );
    ensure!(
        expected.is_none_or(|e| e == plan),
        "The pairing plan changed. Review the current identity, endpoint and peers again."
    );
    let fingerprint = peer.identity.fingerprint()?;
    let mut updates = vec![("paired", json!(peers))];
    #[cfg(target_os = "linux")]
    if role == Role::Node {
        // Offline pairing never revives Web management permissions.
        let key = "management.delegation.v1";
        let current: Value = store.get(key)?.unwrap_or_default();
        let revision = current["revision"]
            .as_u64()
            .unwrap_or_default()
            .checked_add(1)
            .context("invalid grant revision")?;
        updates.push((
            key,
            json!({"revision":revision,"destination":null,"scopes":[]}),
        ));
    }
    if role == Role::Hub {
        // Never let a different certificate inherit grants to the same UUID,
        // including after removal. Pins and membership change atomically.
        for p in &peers {
            let id = &p.identity.id;
            let pin = p.identity.fingerprint()?;
            ensure!(
                pins.get(id).is_none_or(|previous| previous == &pin),
                "The node certificate changed. Pair a new node identity and assign access explicitly."
            );
            pins.insert(id.clone(), pin);
        }
        updates.push(("node_pins", json!(pins)));
    }
    if !apply {
        return Ok(json!({"status":"preview","plan_sha256":plan,
            "local":{"id":app.public.id, "name":app.public.name,"role":role,"fingerprint":app.public.fingerprint()?},
            "peer":{"id":peer.identity.id,"name":peer.identity.name,"fingerprint":fingerprint,
                "endpoint":peer.endpoint,"protocol":peer.identity.protocol},
            "current_peer_count":prior,"new_peer_count":peers.len(),
            "message": if role==Role::Node {"该中心可读取并操作节点的公开能力。节点会向它投递新采集的计量。"}
                else {"允许该节点连接并提交计量。托管账号仍需单独分配。"}
        }));
    }
    store.set_many_with_audit(
        &updates,
        &Audit {
            id: uuid::Uuid::new_v4().to_string(),
            operation: None,
            at: now(),
            capability: action.into(),
            app: String::new(),
            instance: "default".into(),
            plugin: "host".into(),
            status: "ok".into(),
            message: peer.identity.id,
        },
    )?;
    let mut reply = json!({"peers":peers.iter().map(|p|&p.identity.id).collect::<Vec<_>>()});
    if action == "pair.add" {
        reply["fingerprint"] = json!(fingerprint);
    }
    Ok(reply)
}
