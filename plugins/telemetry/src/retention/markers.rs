//! A retired event keeps its canonical identity, not a time-range wildcard.
//! Other events may arrive in the same day, even after a rollup was created.
use super::{Channel, DAY};
use crate::ledger::{self, Entry, Metric};
use agentdrome_metrics::{Usage, text};
use anyhow::{Result, ensure};
use rusqlite::{Connection, functions::FunctionFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const RANK: u8 = 4;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    pub app: String,
    pub id: String,
    pub day: i64,
    pub channel: Channel,
    // Required, even when false. A version without this evidence cannot
    // prove that a new scanner still covers the original identities.
    pub native: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollup: Option<String>,
}

fn digest(id: &str) -> String {
    format!("{:x}", Sha256::digest(ledger::public_id(id)))
}

impl Marker {
    pub fn new(u: &Usage, channel: Channel, native: bool) -> Self {
        Self {
            app: u.app.clone(),
            id: digest(&u.id),
            day: u.at / DAY * DAY,
            channel,
            native,
            rollup: None,
        }
    }
}

pub fn validate(entry: &Entry) -> Result<()> {
    fn hash(id: &str) -> bool {
        id.len() == 64
            && id
                .bytes()
                .all(|x| x.is_ascii_digit() || (b'a'..=b'f').contains(&x))
    }
    fn rollup(id: &str) -> bool {
        id.strip_prefix("retained:").is_some_and(hash)
    }
    match &entry.metric {
        Metric::Retired(m) => {
            text(&m.app)?;
            ensure!(
                hash(&m.id)
                    && m.day >= 0
                    && m.day % DAY == 0
                    && (!m.native || m.channel == Channel::Sessions)
                    && m.rollup.as_deref().is_none_or(rollup),
                "invalid retirement marker"
            );
        }
        Metric::Usage(u) => {
            u.validate()?;
            ensure!(
                rollup(&u.id)
                    && u.at % DAY == 0
                    && u.end.is_some()
                    && u.end == u.at.checked_add(DAY)
                    && matches!(u.source.as_str(), "retained_sessions" | "retained_gateway")
                    && u.quote.is_none()
                    && !u.metadata.as_ref().is_some_and(|m| m.request_id.is_some()),
                "invalid retained daily total"
            );
        }
        _ => anyhow::bail!("unexpected retained metric"),
    }
    Ok(())
}

pub fn prior(db: &Connection, node: &str, app: &str, id: &str) -> Result<Option<Entry>> {
    let mut stmt = db.prepare_cached(
        "SELECT * FROM entries WHERE node=?1 AND kind='retired' AND app=?2 AND id=?3",
    )?;
    let mut rows = stmt.query((node, app, digest(id)))?;
    rows.next()?.map(Entry::readback).transpose()
}

// A later imported aggregate or successful proxy may represent the SAME
// retired details under a different key. The projection needed to prove it
// does not was intentionally discarded. Do not guess or silently discard it.
pub fn check_overlap(db: &Connection, node: &str, row: &Usage) -> Result<()> {
    let (start, last) = if let Some(end) = row.end {
        (row.at, end - 1)
    } else if row.source == "proxy" && row.status_code.is_some_and(|v| (200..300).contains(&v)) {
        (
            row.at.saturating_sub(600).max(0),
            row.at.saturating_add(600),
        )
    } else {
        return Ok(());
    };
    ensure!(
        !db.prepare_cached(
            "SELECT 1 FROM entries WHERE node=?1 AND app=?2 AND kind='retired' AND rank=4
            AND origin='retained_sessions' AND at BETWEEN ?3 AND ?4"
        )?
        .exists((node, &row.app, start / DAY * DAY, last / DAY * DAY))?,
        "legacy rollup or proxy overlaps retained events"
    );
    Ok(())
}

// An old binary understands the original entries table but not marker
// semantics. Once markers exist it must not overwrite the ledger, even when
// it is opened directly after a program downgrade.
pub fn register(db: &Connection) -> Result<()> {
    db.create_scalar_function(
        "retirement_id_v1",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(digest(ctx.get_raw(0).as_str()?)),
    )?;
    Ok(())
}

pub fn protect(db: &Connection) -> Result<()> {
    // SQLite fails before a statement can alter the ledger if the writer
    // is missing the marker-aware key function, including DELETE and UPSERT.
    for (kind, op) in [
        ("insert", "INSERT"),
        ("update", "UPDATE"),
        ("delete", "DELETE"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS retention_{kind} BEFORE {op} ON entries
               WHEN length(retirement_id_v1(''))<>64
               BEGIN SELECT RAISE(ABORT,'unsupported retention writer'); END;"
        ))?;
    }
    Ok(())
}

pub fn present(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM entries WHERE rank=4
            UNION ALL SELECT 1 FROM entries WHERE rank BETWEEN 1 AND 3
                AND json_type(body,'$.native_history')='true'",
        )?
        .exists([])?)
}

pub fn require_coverage(db: &Connection) -> Result<()> {
    ensure!(
        !db.prepare_cached(
            "SELECT 1 FROM entries WHERE kind='retired' AND
             coalesce(json_type(body,'$.metric.retired.native'),'') NOT IN ('true','false')"
        )?
        .exists([])?,
        "retired scanner coverage is unknown"
    );
    Ok(())
}

/// Verify a coherent snapshot before archiving or publishing it. A single
/// restore page is allowed to hold only one side of a rollup relationship.
pub fn check_ledger(db: &Connection) -> Result<()> {
    if !present(db)? {
        return Ok(());
    }
    ensure!(
        !db.prepare(
            "SELECT 1 FROM entries e WHERE kind='usage' AND rank<4 AND EXISTS(
            SELECT 1 FROM entries r WHERE r.node=e.node AND r.app=e.app AND r.kind='retired'
              AND r.id=retirement_id_v1(e.id))"
        )?
        .exists([])?,
        "active usage conflicts with a retired event"
    );
    ensure!(
        !db.prepare(
            "SELECT 1 FROM entries e WHERE kind='usage' AND rank<4
         AND (until IS NOT NULL OR origin='proxy')
         AND EXISTS(SELECT 1 FROM entries r WHERE r.node=e.node AND r.app=e.app
             AND r.kind='retired' AND r.rank=4 AND r.origin='retained_sessions'
             AND r.at>CASE WHEN e.until IS NULL THEN e.at-600 ELSE e.at END-86400
             AND r.at<coalesce(e.until,e.at+601))"
        )?
        .exists([])?,
        "legacy rollup or proxy overlaps retained events"
    );
    let mut proof = super::Membership::default();
    let mut stmt = db.prepare("SELECT * FROM entries WHERE rank=4 ORDER BY node,kind,app,id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        proof.accept(&Entry::readback(row)?)?;
    }
    proof.finish()
}

/// Run after the complete transaction has been staged, before committing.
pub fn verify(db: &Connection) -> Result<()> {
    if !present(db)? {
        return Ok(());
    }
    check_ledger(db)?;
    protect(db)
}

/// An explicit overwrite may replace a disabled ledger but cannot reset
/// its retirement history. A later purge can detach an old rollup.
pub fn verify_replacement(db: &Connection) -> Result<()> {
    // A disabled destination may have learned about a native replay since
    // the imported detail was recorded. A stale copy must not lose it.
    ensure!(
        !db.prepare(
            "SELECT 1 FROM entries e WHERE e.rank BETWEEN 1 AND 3
                AND json_type(e.body,'$.native_history')='true'
                AND NOT EXISTS(SELECT 1 FROM staged s WHERE
                    s.node=e.node AND s.app=e.app AND s.kind='usage' AND s.id=e.id
                    AND (json_extract(s.body,'$.rank')=0 OR json_type(s.body,'$.native_history')='true'))
                AND NOT EXISTS(SELECT 1 FROM staged s WHERE
                    s.node=e.node AND s.app=e.app AND s.kind='retired' AND s.id=retirement_id_v1(e.id)
                    AND json_type(s.body,'$.metric.retired.native')='true')"
        )?.exists([])?,
        "replacement would discard native scanner evidence"
    );
    ensure!(
        !db.prepare(
            "SELECT 1 FROM entries r LEFT JOIN staged s USING(node,kind,app,id)
         WHERE r.kind='retired' AND (
            s.id IS NULL
            OR json_type(r.body,'$.metric.retired.native') IS NULL
            OR json_extract(r.body,'$.metric.retired.native')>json_extract(s.body,'$.metric.retired.native')
            OR (json_extract(s.body,'$.metric.retired.rollup') IS NOT NULL
                AND json_extract(s.body,'$.metric.retired.rollup') IS NOT json_extract(r.body,'$.metric.retired.rollup'))
            OR json_remove(r.body,'$.metric.retired.rollup','$.metric.retired.native')
                <>json_remove(s.body,'$.metric.retired.rollup','$.metric.retired.native')
         )"
        )?
        .exists([])?,
        "replacement would discard existing retirement markers"
    );
    Ok(())
}
