//! The scanner's cache contains only sanitized counters. A host cursor points
//! into a persistent change journal. Collection never marks a batch delivered.
use crate::{agy, codex, read};
use agentdrome_metrics::Usage;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Deserialize)]
pub struct Request {
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize, Deserialize)]
enum Parsed {
    Codex(codex::Segment),
    Agy(Vec<Usage>),
}

fn stamp(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file(), "invalid transcript file");
    Ok(format!(
        "3:{}:{}",
        meta.len(),
        meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
    ))
}

fn load(db: &Connection, path: &Path, app: &str) -> Result<Parsed> {
    let key = format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()));
    let version = stamp(path)?;
    let cached: Option<String> = db
        .query_row(
            "SELECT payload FROM files WHERE key=?1 AND version=?2",
            params![key, version],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(data) = cached
        && let Ok(parsed) = serde_json::from_str(&data)
    {
        return Ok(parsed);
    }
    let parsed = if app == "codex" {
        Parsed::Codex(codex::parse(path)?)
    } else {
        Parsed::Agy(agy::parse(path)?)
    };
    ensure!(stamp(path)? == version, "transcript changed while scanning");
    db.execute(
        "INSERT OR REPLACE INTO files(key,version,payload) VALUES (?1,?2,?3)",
        params![key, version, serde_json::to_string(&parsed)?],
    )?;
    Ok(parsed)
}

/// Resolve copies across profiles before assigning revisions. Two corrections
/// at the same timestamp cannot be ordered reliably by path. Defer that key
/// and leave any earlier acknowledged value intact.
fn recent_first<'a>(rows: &'a mut [Usage], deferred: &mut usize) -> Vec<&'a Usage> {
    rows.sort_unstable_by(|a, b| a.id.cmp(&b.id).then_with(|| b.at.cmp(&a.at)));
    let mut unique = Vec::with_capacity(rows.len());
    for copies in rows.chunk_by(|a, b| a.id == b.id) {
        let latest = &copies[0];
        if copies
            .iter()
            .any(|other| other.at == latest.at && other != latest)
        {
            *deferred += 1;
        } else {
            unique.push(latest);
        }
    }
    unique.sort_by_key(|row| Reverse(row.at));
    unique
}

fn refresh(
    db: &mut Connection,
    app: &str,
    base: &Path,
    managed: &[PathBuf],
    checkpoint_interval: Duration,
) -> Result<()> {
    // Replaying an acknowledged cursor on an idle machine only needs file
    // metadata. Avoid decoding every historical sample on each polling tick.
    let mut files = read::files(app, base, false)?;
    let mut deferred = 0;
    for root in managed {
        match read::files(app, root, true) {
            Ok(more) => files.extend(more),
            Err(_) => deferred += 1,
        }
    }
    files.sort_unstable();
    files.dedup();
    let mut digest = Sha256::new();
    for path in &files {
        digest.update(Sha256::digest(path.as_os_str().as_encoded_bytes()));
        digest.update(stamp(path).unwrap_or_default());
    }
    let inventory = format!("{:x}", digest.finalize());
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let same: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM inventory WHERE digest=?1)",
        [&inventory],
        |r| r.get(0),
    )?;
    if same && deferred == 0 {
        return Ok(());
    }
    // A cold scan can outlive a host request. Only the per-file cache is safe
    // to checkpoint early. A different writer invalidates this in-memory view.
    let data_version =
        |db: &Connection| db.query_row("PRAGMA data_version", [], |r| r.get::<_, u64>(0));
    let version = data_version(&tx)?;
    let mut checkpoint = Instant::now();
    let mut segments = Vec::new();
    let mut records = Vec::new();
    for path in files {
        match load(&tx, &path, app) {
            Ok(Parsed::Agy(rows)) => records.extend(rows),
            Ok(Parsed::Codex(segment)) => segments.push(segment),
            Err(e) if e.is::<rusqlite::Error>() => return Err(e),
            Err(_) => deferred += 1,
        }
        if checkpoint.elapsed() >= checkpoint_interval {
            tx.commit()?;
            tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(data_version(&tx)? == version, "concurrent journal update");
            checkpoint = Instant::now();
        }
    }
    deferred += codex::combine(&segments, &mut records);
    // Only reorder the resolved measurements. Replay detection and cumulative
    // deltas require the original timeline. Previously issued cursors continue
    // to refer to the same sequence numbers, even across a version upgrade.
    persist(&tx, &mut records, &mut deferred)?;
    tx.execute("UPDATE meta SET deferred=?1", [deferred])?;
    tx.execute("DELETE FROM inventory", [])?;
    if deferred == 0 {
        tx.execute("INSERT INTO inventory(digest) VALUES(?1)", [inventory])?;
    }
    tx.commit()?;
    Ok(())
}

fn persist(db: &Connection, records: &mut [Usage], deferred: &mut usize) -> Result<()> {
    let mut lookup = db.prepare("SELECT payload, revision FROM metering WHERE id=?1")?;
    let mut write =
        db.prepare("INSERT OR REPLACE INTO metering(id,payload,revision) VALUES (?1,?2,?3)")?;
    for row in recent_first(records, deferred) {
        let payload = serde_json::to_string(row)?;
        let previous: Option<(String, u64)> = lookup
            .query_row([&row.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let version = match previous {
            Some((body, _)) if body == payload => continue,
            Some((_, revision)) => revision + 1,
            None => 1,
        };
        write.execute(params![row.id, payload, version])?;
    }
    Ok(())
}

pub fn collect(
    dir: &Path,
    app: &str,
    base: &Path,
    managed: &[PathBuf],
    request: Request,
) -> Result<Value> {
    let limit = request.limit.unwrap_or(100);
    ensure!((1..=500).contains(&limit), "limit must be 1..500");
    fs::create_dir_all(dir)?;
    let namespace = format!("{:x}", Sha256::digest(base.as_os_str().as_encoded_bytes()));
    let mut db = Connection::open(dir.join(format!("{app}-{}.db", &namespace[..16])))?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS files(key TEXT PRIMARY KEY, version TEXT NOT NULL, payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS inventory(digest TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS metering(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL UNIQUE,payload TEXT NOT NULL,revision INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS meta(id INTEGER PRIMARY KEY,epoch TEXT NOT NULL,deferred INTEGER NOT NULL);
        INSERT OR IGNORE INTO meta VALUES (1,lower(hex(randomblob(12))),0);")?;
    let epoch: String = tx.query_row("SELECT epoch FROM meta", [], |r| r.get(0))?;
    let mut seq = match request.cursor.as_deref() {
        None | Some("") => 0,
        Some(cursor) => {
            let (id, pos) = cursor
                .split_once(':')
                .ok_or_else(|| anyhow::anyhow!("invalid usage cursor"))?;
            if id == epoch { pos.parse::<u64>()? } else { 0 }
        }
    };
    let latest: u64 = tx.query_row("SELECT coalesce(max(seq),0) FROM metering", [], |r| {
        r.get(0)
    })?;
    ensure!(seq <= latest, "usage cursor past end");
    // Revisions replace rows and leave gaps. Count actual pending records,
    // and rescan at the tail so a resumed backfill includes newer sessions
    // before reporting that the journal has been fully consumed.
    let pending = |db: &Connection| {
        db.query_row("SELECT count(*) FROM metering WHERE seq>?1", [seq], |r| {
            r.get::<_, usize>(0)
        })
    };
    let mut available = pending(&tx)?;
    if seq == 0 || available <= limit {
        tx.commit()?;
        refresh(&mut db, app, base, managed, Duration::from_secs(5))?;
        tx = db.transaction()?;
        available = pending(&tx)?;
    }
    let deferred: usize = tx.query_row("SELECT deferred FROM meta", [], |r| r.get(0))?;
    let mut records = vec![];
    {
        let mut stmt = tx.prepare(
            "SELECT seq,payload,revision FROM metering WHERE seq>?1 ORDER BY seq LIMIT ?2",
        )?;
        let mut results = stmt.query(params![seq, limit])?;
        while let Some(row) = results.next()? {
            seq = row.get(0)?;
            let mut record: Usage = serde_json::from_str(&row.get::<_, String>(1)?)?;
            record.revision = row.get(2)?;
            records.push(record);
        }
    }
    let remaining = available - records.len();
    tx.commit()?;
    Ok(
        json!({"records":records,"has_more":remaining > 0,"remaining":remaining,
            "deferred":deferred,"cursor":format!("{epoch}:{seq}")}),
    )
}

#[cfg(test)]
mod tests;
