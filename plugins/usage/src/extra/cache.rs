//! Persist only whitelisted measurements. Keep a disk-backed index of copies
//! instead of retaining all files, messages or duplicate groups in RAM.
mod gaps;

use super::{files, gemini, grok, lines, opencode};
use crate::journal;
use agentdrome_metrics::Usage;
use anyhow::{Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub(super) struct Sink<'a> {
    pub db: &'a Connection,
    pub(super) file: &'a str,
    pub deferred: bool,
}

impl Sink<'_> {
    /// The source, not filesystem traversal order, determines which copy
    /// wins. Equally ranked incompatible copies need another observation.
    pub fn emit(&mut self, row: Option<Usage>, priority: i64, updated: i64) -> Result<()> {
        let Some(row) = row else {
            self.deferred = true;
            return Ok(());
        };
        row.validate()?;
        self.db
            .prepare_cached(
                "INSERT INTO extra_items(file,id,priority,updated,at,payload,conflict)
             VALUES (?1,?2,?3,?4,?5,?6,0)
             ON CONFLICT(file,id) DO UPDATE SET
                 conflict=(excluded.priority,excluded.updated)=(priority,updated)
                          AND (conflict OR payload<>excluded.payload),
                 priority=excluded.priority, updated=excluded.updated,
                 at=excluded.at, payload=excluded.payload
             WHERE (excluded.priority,excluded.updated)>=(priority,updated)",
            )?
            .execute(params![
                self.file,
                row.id,
                priority,
                updated,
                row.at,
                serde_json::to_string(&row)?
            ])?;
        Ok(())
    }
}

fn version(app: &str, path: &Path) -> Result<(String, bool)> {
    // Recheck pre-upgrade parsers once. The journal generation and prior
    // revisions survive, including for files that are no longer accessible.
    let (stamp, empty) = files::state(path)?;
    let mut version = format!("v2:{stamp}");
    if app == "opencode" {
        version.push_str(&opencode::sidecars(path)?);
    }
    Ok((version, empty))
}

fn load(db: &Connection, app: &str, home: &Path, path: &Path) -> Result<()> {
    let key = gaps::key(path);
    let (stamp, empty) = version(app, path)?;
    let same: bool = db
        .prepare_cached(
            "SELECT EXISTS(
        SELECT 1 FROM extra_files WHERE file=?1 AND stamp=?2)",
        )?
        .query_row(params![key, stamp], |r| r.get(0))?;
    if !same {
        // Track both removed and new IDs across cold-scan checkpoints.
        // A change in one transcript must not reprice or deserialize the
        // entire installation on each tick.
        gaps::withdraw(db, &key)?;
        let mut sink = Sink {
            db,
            file: &key,
            deferred: false,
        };
        match app {
            "gemini" => gemini::parse(path, &mut sink)?,
            "grokbuild" => grok::parse(path, &mut sink)?,
            "opencode" => opencode::parse(path, &mut sink)?,
            _ => lines::parse(app, path, &mut sink)?,
        }
        ensure!(version(app, path)?.0 == stamp, "source changed during scan");
        // Truncating a known transcript is also the first step of rewriting
        // it. A new, empty file has no previous IDs to hold.
        if empty {
            sink.deferred |= db.query_row(
                "SELECT EXISTS(SELECT 1 FROM extra_gaps WHERE file=?1)",
                [&key],
                |r| r.get::<_, bool>(0),
            )?;
        }
        gaps::scanned(db, &key, path, home, sink.deferred)?;
        db.prepare_cached(
            "INSERT OR IGNORE INTO extra_pending SELECT id FROM extra_items WHERE file=?1",
        )?
        .execute([&key])?;
        db.prepare_cached(
            "INSERT OR REPLACE INTO extra_files(file,stamp,deferred) VALUES(?1,?2,?3)",
        )?
        .execute(params![key, stamp, sink.deferred])?;
    }
    db.prepare_cached("INSERT OR IGNORE INTO seen(file) VALUES(?1)")?
        .execute([key])?;
    Ok(())
}

pub fn refresh(db: &mut Connection, app: &str, home: &Path) -> Result<()> {
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS extra_items(
            file TEXT, id TEXT, priority INTEGER, updated INTEGER,
            at INTEGER, payload TEXT, conflict INTEGER, PRIMARY KEY(file,id)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS extra_keys ON extra_items(id,priority,updated);
         CREATE TABLE IF NOT EXISTS extra_files(
            file TEXT PRIMARY KEY, stamp TEXT, deferred INTEGER) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS extra_order(
            id TEXT PRIMARY KEY, priority INTEGER, updated INTEGER) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS extra_pending(id TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS extra_conflicts(id TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TEMP TABLE seen(file TEXT PRIMARY KEY) WITHOUT ROWID;",
    )?;
    gaps::init(&tx)?;
    // Earlier extra journals could advance extra_order but skip the matching
    // revision when the winner's event clock went backwards. Reconsider just
    // these cached IDs once, without resetting cursors or rescanning files.
    if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 0 {
        tx.execute_batch(
            "INSERT OR IGNORE INTO extra_pending
             SELECT a.id FROM extra_items a
             JOIN extra_order o USING(id,priority,updated)
             JOIN metering m USING(id)
             WHERE a.payload <> m.payload AND a.at < json_extract(m.payload, '$.at');
             PRAGMA user_version=1;",
        )?;
    }
    let data_version =
        |db: &Connection| db.query_row("PRAGMA data_version", [], |r| r.get::<_, u64>(0));
    let start = data_version(&tx)?;
    let mut checkpoint = Instant::now();
    files::visit(app, home, |entry| {
        match entry {
            files::Visit::Unavailable(path) => gaps::unavailable(&tx, path)?,
            files::Visit::Replaced(old, new) => gaps::replaced(&tx, old, new)?,
            files::Visit::File(path) => {
                let save = tx.savepoint()?;
                match load(&save, app, home, path) {
                    Ok(()) => save.commit()?,
                    Err(e) if e.is::<rusqlite::Error>() => return Err(e),
                    Err(_) => {
                        save.finish()?;
                        gaps::unavailable(&tx, path)?;
                    }
                }
            }
        }
        // Only publish a new revision after the complete inventory has
        // been reconciled. Cold scans may outlive the host's RPC budget.
        if checkpoint.elapsed() >= Duration::from_secs(5) {
            tx.execute_batch("COMMIT; BEGIN IMMEDIATE;")?;
            ensure!(data_version(&tx)? == start, "concurrent journal update");
            checkpoint = Instant::now();
        }
        Ok(())
    })?;
    let mut deferred = gaps::reconcile(&tx)?;
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM extra_pending)", [], |r| {
        r.get(0)
    })? {
        merge(&tx, app)?;
    }
    deferred += tx.query_row(
        "SELECT (SELECT count(*) FROM extra_files WHERE deferred=1) +
                (SELECT count(*) FROM extra_conflicts)",
        [],
        |r| r.get::<_, usize>(0),
    )?;
    tx.execute("UPDATE meta SET deferred=?1", [deferred])?;
    tx.commit()?;
    Ok(())
}

fn merge(db: &Connection, app: &str) -> Result<()> {
    if app == "grokbuild" {
        grok::expand(db)?;
    }
    // Rank by native evidence first. A newer DB row or completed message
    // disappearing does not authorize a rollback to an old archived copy.
    db.execute_batch(
        "DELETE FROM extra_conflicts WHERE id IN (SELECT id FROM extra_pending);
         CREATE TEMP TABLE winners AS
         SELECT a.id,a.priority,a.updated,max(a.at) AS at,min(a.payload) AS payload,
                max(a.conflict) OR min(a.payload)<>max(a.payload) AS conflict
           FROM extra_items a
          WHERE a.id IN (SELECT id FROM extra_pending)
            AND NOT EXISTS (SELECT 1 FROM extra_items b
                     WHERE b.id=a.id AND (b.priority,b.updated)>(a.priority,a.updated))
            AND NOT EXISTS (SELECT 1 FROM extra_gaps g
                     WHERE g.id=a.id AND (g.priority,g.updated)>=(a.priority,a.updated))
            AND NOT EXISTS (SELECT 1 FROM extra_order o
                     WHERE o.id=a.id AND (o.priority,o.updated)>(a.priority,a.updated))
          GROUP BY a.id;",
    )?;
    if app == "grokbuild" {
        grok::reconcile(db)?;
    }
    db.execute_batch(
        "INSERT INTO extra_conflicts SELECT id FROM winners WHERE conflict;
         INSERT OR REPLACE INTO extra_order SELECT id,priority,updated FROM winners WHERE NOT conflict;
         DELETE FROM extra_pending;"
    )?;
    let mut query =
        db.prepare("SELECT payload FROM winners WHERE NOT conflict ORDER BY at DESC,id")?;
    let mut rows = query.query([])?;
    let mut batch = Vec::with_capacity(256);
    while let Some(row) = rows.next()? {
        let item: Usage = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
        batch.push(item);
        if batch.len() == 256 {
            journal::persist_ranked(db, &batch)?;
            batch.clear();
        }
    }
    journal::persist_ranked(db, &batch)
}
