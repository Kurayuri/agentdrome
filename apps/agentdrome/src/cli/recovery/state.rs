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
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path};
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

fn get<T: DeserializeOwned>(db: &Connection, key: &str) -> Result<Option<T>> {
    let raw: Option<String> = db
        .query_row("SELECT v FROM kv WHERE k=?1", [key], |row| row.get(0))
        .optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub(super) struct Report {
    pub node: Value,
    pub disabled_probe_plans: usize,
}

// Restoring an older snapshot must never restore permission to spend. Keep
// every receipt, reservation and consumed window, including interrupted runs.
// Check only the v1 envelope and the authorization fields we actually change.
fn disarm_probes(db: &Connection) -> Result<usize> {
    const KEY: &str = "probes.v1";
    let Some(mut state) = get::<Value>(db, KEY)? else {
        return Ok(0);
    };
    ensure!(state["history"].is_array(), "invalid probe history");
    let lanes = state
        .get_mut("lanes")
        .and_then(Value::as_object_mut)
        .context("invalid probe lanes")?;
    let mut disabled = 0;
    for lane in lanes.values_mut() {
        let epoch = lane["epoch"].as_u64().context("invalid probe epoch")?;
        if lane["plan"].is_null() {
            continue;
        }
        ensure!(lane["plan"].is_object(), "invalid probe plan");
        lane["epoch"] = json!(epoch.checked_add(1).context("probe epoch overflow")?);
        lane["plan"] = Value::Null;
        disabled += 1;
    }
    if disabled > 0 {
        let count = db.execute(
            "UPDATE kv SET v=?1 WHERE k=?2",
            (serde_json::to_string(&state)?, KEY),
        )?;
        ensure!(count == 1, "ambiguous probe state");
    }
    Ok(disabled)
}

// Removing the old delegation must not turn a remotely approved schedule
// into an unrestricted local one. A later local edit owns its own revision.
fn pause_delegated_collection(db: &Connection) -> Result<()> {
    const KEY: &str = "collection.schedule.v1";
    let Some(Some(lease)) = get::<Option<Value>>(db, crate::management::schedule::COLLECTION)?
    else {
        return Ok(());
    };
    let revision = lease["revision"]
        .as_u64()
        .context("invalid schedule lease")?;
    if let Some(mut state) = get::<Value>(db, KEY)?
        && state["revision"]
            .as_u64()
            .context("invalid schedule revision")?
            == revision
    {
        state["paused"] = Value::Bool(true);
        let count = db.execute(
            "UPDATE kv SET v=?1 WHERE k=?2",
            (serde_json::to_string(&state)?, KEY),
        )?;
        ensure!(count == 1, "ambiguous collection state");
    }
    Ok(())
}

fn validate(root: &File) -> Result<Report> {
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
    let public = identity(root, &node)?;
    check_peers(&public, node.role, &peers)?;

    // The archive checked file contents. Check host state using the same
    // decoder as startup and require the active and rollback executables.
    for hash in agentdrome_core::Store::validate_recovery(&db, &crate::distribution::grants(false))?
    {
        let stamp = files::inspect(root, &Path::new("installed").join(hash))?;
        ensure!(
            !stamp.dir && stamp.mode & 0o100 != 0,
            "missing installed file"
        );
    }
    agentdrome_core::Store::validate_recovery_packages(&db, root)?;
    let disabled_probe_plans = disarm_probes(&db)?;
    pause_delegated_collection(&db)?;
    // Restoring an archive must not revive revoked browser credentials.
    // The recovered owner performs a new one-time trust bootstrap.
    db.execute(
        "DELETE FROM kv WHERE k IN ('console.devices.v1','console.identity.v1','console.bootstrap.v1','management.delegation.v1','management.instances.v1') OR k GLOB 'management.login.v1.*' OR k GLOB 'management.schedule.v1.*'",
        [],
    )?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    ensure!(busy == 0, "checkpoint failed");
    db.close().map_err(|(_, e)| e)?;
    files::open(root, Path::new("host.sqlite3"), false)?.sync_all()?;
    Ok(Report {
        node: json!({
            "id":node.id,
            "role":node.role,
            "fingerprint":public.fingerprint()?,
            "paired_count":peers.len(),
        }),
        disabled_probe_plans,
    })
}

pub(super) fn prepare(root: &File) -> Result<Report> {
    let report = validate(root)
        .map_err(|_| anyhow!("恢复副本的数据库、节点身份、配对、自动任务或已安装插件校验失败"))?;
    // Fresh empty inode, never a copy of the previous instance's lock.
    files::create(root, Path::new("host.lock"))?.sync_all()?;
    Ok(report)
}
