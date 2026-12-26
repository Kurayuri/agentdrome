//! Only open SQLite in the new, private staging directory. Opening a live
//! Store would initialize plugins, change audit state and write to the source.
use super::files;
use agentdrome_contracts::{Node, PROTOCOL};
use agentdrome_transport::{Peer, PublicIdentity, check_peers};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig};
use rustls::{crypto::aws_lc_rs, pki_types::PrivatePkcs8KeyDer, sign::CertifiedKey};
use serde::{Deserialize, de::DeserializeOwned};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Material<'a> {
    certificate: &'a str,
    private_key: &'a str,
}

// Identity::load is intentionally not used here. It can create a new
// identity on first use and postpones key matching until a TLS handshake.
fn identity(root: &File, node: &Node) -> Result<PublicIdentity> {
    let mut raw = Zeroizing::new(Vec::new());
    files::open(root, Path::new("tls-identity.json"), false)?
        .take(65536)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() < 65536, "invalid identity");
    let material: Material<'_> = serde_json::from_slice(&raw)?;
    let cert = STANDARD.decode(material.certificate)?;
    let private = PrivatePkcs8KeyDer::from(STANDARD.decode(material.private_key)?);
    CertifiedKey::from_der(
        vec![cert.into()],
        private.into(),
        &aws_lc_rs::default_provider(),
    )?
    .keys_match()?;
    let public = PublicIdentity {
        protocol: PROTOCOL,
        id: node.id.clone(),
        name: node.name.clone(),
        certificate: material.certificate.to_owned(),
    };
    public.verify()?;
    Ok(public)
}

#[derive(Deserialize)]
struct Previous {
    hash: String,
}

#[derive(Deserialize)]
struct Registry {
    installed: BTreeMap<String, String>,
    #[serde(default)]
    previous: BTreeMap<String, Previous>,
}

fn get<T: DeserializeOwned>(db: &Connection, key: &str) -> Result<Option<T>> {
    let raw: Option<String> = db
        .query_row("SELECT v FROM kv WHERE k=?1", [key], |row| row.get(0))
        .optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

fn validate(root: &File) -> Result<()> {
    let path = files::fd_path(root);
    let db = Connection::open_with_flags(
        path.join("host.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    db.pragma_update(None, "trusted_schema", false)?;
    let check: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    ensure!(check == "ok", "database integrity");
    let node: Node = get(&db, "identity")?.context("missing identity")?;
    let peers: Vec<Peer> = get(&db, "paired")?.unwrap_or_default();
    check_peers(&identity(root, &node)?, node.role, &peers)?;

    if let Some(registry) = get::<Registry>(&db, "registry")? {
        // archive::scan already checked the content against each digest.
        // Also reject missing registered files, including rollback versions.
        for hash in registry
            .installed
            .values()
            .chain(registry.previous.values().map(|p| &p.hash))
        {
            ensure!(
                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid digest"
            );
            let stamp = files::inspect(root, &Path::new("installed").join(hash))?;
            ensure!(
                !stamp.dir && stamp.mode & 0o100 != 0,
                "missing installed file"
            );
        }
    }
    // Old browser sessions may have been revoked since this backup.
    db.execute("DELETE FROM kv WHERE k='console.devices.v1'", [])?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    ensure!(busy == 0, "checkpoint failed");
    db.close().map_err(|(_, e)| e)?;
    files::open(root, Path::new("host.sqlite3"), false)?.sync_all()?;
    Ok(())
}

pub(super) fn prepare(root: &File) -> Result<()> {
    validate(root).map_err(|_| anyhow!("恢复副本的数据库、节点身份、配对或已安装插件校验失败"))?;
    // Fresh empty inode, never a copy of the previous instance's lock.
    files::create(root, Path::new("host.lock"))?.sync_all()?;
    Ok(())
}
