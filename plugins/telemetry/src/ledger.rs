//! One durable logical key per node, kind, application and source identifier.
//! Canonical entries retain displaced observations for reconciliation.
//! The reporting view is the only input to history and totals.
mod identity;
use crate::retention;
use agentdrome_metrics::{Observation, Usage, UsageMetadata, text};
use anyhow::{Result, ensure};
pub use identity::{public_id, stored_id};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Usage(Box<Usage>),
    Quota(Box<Observation>),
    Retired(Box<retention::Marker>),
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub node: String,
    /// 0 = native, 1 = switch, 2 = client ledger, 3 = committed central history,
    /// 4 = ledger-owned retention marker or additive local rollup.
    pub rank: u8,
    /// An imported detail can supersede a native measurement, or the
    /// scanner can encounter that ID after import. Keep this witness separate
    /// from the winning price, attribution, revision and source authority.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_history: bool,
    pub metric: Metric,
}

type Projection<'a> = (i64, Option<i64>, &'a str, &'a str, &'a str, String);

impl Entry {
    pub fn native(&self) -> bool {
        match &self.metric {
            Metric::Usage(u) => self.native_history || self.rank == 0 && u.source != "gateway",
            Metric::Retired(m) => m.native,
            Metric::Quota(_) => false,
        }
    }

    pub fn requires_v3(&self) -> bool {
        self.rank == retention::RANK || self.native_history
    }

    pub fn key(&self) -> (&str, &str, &str, &str) {
        let (kind, app, id) = match &self.metric {
            Metric::Usage(u) => ("usage", &u.app, &u.id),
            Metric::Quota(q) => ("quota", &q.app, &q.id),
            Metric::Retired(m) => ("retired", &m.app, &m.id),
        };
        (&self.node, kind, app, id)
    }
    pub fn validate(&self) -> Result<()> {
        text(&self.node)?;
        ensure!(
            !self.native_history
                || (1..=3).contains(&self.rank)
                    && matches!(&self.metric, Metric::Usage(u) if u.end.is_none() && !u.id.starts_with("gateway:")),
            "unexpected native scanner evidence"
        );
        if self.rank == retention::RANK {
            return retention::validate(self);
        }
        ensure!(self.rank <= 3, "unknown source authority");
        match &self.metric {
            Metric::Usage(u) => {
                if self.rank == 0 {
                    ensure!(
                        (u.source == "gateway") == u.id.starts_with("gateway:"),
                        "gateway observations have a reserved identifier namespace"
                    );
                }
                ensure!(
                    u.end.is_none() || self.rank > 0,
                    "only historical snapshots contain aggregates"
                );
                u.validate()
            }
            Metric::Quota(q) => q.validate(),
            Metric::Retired(_) => anyhow::bail!("unexpected marker authority"),
        }
    }
    fn projection(&self) -> Projection<'_> {
        match &self.metric {
            Metric::Usage(u) => {
                let origin = match u.source.as_str() {
                    "gateway" if self.rank == 0 => "gateway",
                    "retained_gateway" if self.rank == retention::RANK => "gateway",
                    "proxy" if u.status_code.is_some_and(|v| (200..300).contains(&v)) => "proxy",
                    "session_log" | "codex_session" | "agy_session" | "gemini_session"
                    | "opencode_session" | "grok_session" | "pi_session" => "session",
                    _ => "",
                };
                (
                    u.at,
                    u.end,
                    &u.provider,
                    u.model.as_str(),
                    origin,
                    format!(
                        "{}/{}/{}/{}",
                        u.input, u.output, u.cache_read, u.cache_write
                    ),
                )
            }
            Metric::Quota(q) => (q.at, None, &q.provider, "", "", "".to_owned()),
            Metric::Retired(m) => (
                m.day,
                None,
                "",
                "",
                m.channel.marker_origin(),
                String::new(),
            ),
        }
    }

    /// Check the independently stored body and every SQL reporting column.
    /// A hidden detail or a quota window cannot be verified from a total.
    pub fn readback(row: &rusqlite::Row<'_>) -> Result<Self> {
        let entry: Self = serde_json::from_str(row.get_ref("body")?.as_str()?)?;
        entry.validate()?;
        let key = (
            row.get_ref("node")?.as_str()?,
            row.get_ref("kind")?.as_str()?,
            row.get_ref("app")?.as_str()?,
            row.get_ref("id")?.as_str()?,
        );
        let actual = (
            row.get("at")?,
            row.get("until")?,
            row.get_ref("provider")?.as_str()?,
            row.get_ref("model")?.as_str()?,
            row.get_ref("origin")?.as_str()?,
            row.get("signature")?,
        );
        ensure!(
            entry.key() == key
                && entry.projection() == actual
                && entry.rank == row.get::<_, u8>("rank")?,
            "ledger reporting columns do not match record"
        );
        Ok(entry)
    }

    pub fn write(&self, db: &Connection) -> Result<()> {
        let (node, kind, app, id) = self.key();
        let (at, until, provider, model, origin, signature) = self.projection();
        db.prepare_cached("INSERT INTO entries(node,kind,app,id,at,until,provider,model,origin,signature,rank,body)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(node,kind,app,id) DO UPDATE SET at=excluded.at,until=excluded.until,
             provider=excluded.provider,model=excluded.model,origin=excluded.origin,
             signature=excluded.signature,rank=excluded.rank,body=excluded.body")?
            .execute(params![node,kind,app,id,at,until,provider,model,origin,signature,self.rank,serde_json::to_string(self)?])?;
        Ok(())
    }
}

pub fn same_measurement(a: &Usage, b: &Usage) -> bool {
    a.at == b.at
        && a.source == b.source
        && a.model == b.model
        && a.tokens_known() == b.tokens_known()
        && (a.input, a.output, a.cache_read, a.cache_write)
            == (b.input, b.output, b.cache_read, b.cache_write)
}

/// A rebuilt scanner can have a different view of the same session's
/// location. A newer counter revision must not transfer its ownership.
/// Conflicting corrections keep their original quotation in quarantine.
fn preserves_origin(before: &Usage, after: &Usage) -> bool {
    if before.provider != after.provider || before.source != after.source {
        return false;
    }
    let Some(old) = &before.metadata else {
        // v1 did not carry a profile binding.
        return true;
    };
    let unknown = UsageMetadata::default();
    let new = after.metadata.as_ref().unwrap_or(&unknown);
    old.evidence == new.evidence
        && old.source_ref == new.source_ref
        && old.instance == new.instance
        && old.account_ref == new.account_ref
        && old.provider_ref == new.provider_ref
        && old.config_revision == new.config_revision
        && old.provider_revision == new.provider_revision
}

/// An exact key lookup shared by ingestion and the pre-commit review.
pub fn lookup(db: &Connection, key: (&str, &str, &str, &str)) -> Result<Option<Entry>> {
    let body: Option<String> = db
        .prepare_cached("SELECT body FROM entries WHERE node=?1 AND kind=?2 AND app=?3 AND id=?4")?
        .query_row(key, |r| r.get(0))
        .optional()?;
    Ok(body.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub fn replayed(prior: &Entry, row: &Usage) -> bool {
    let Metric::Usage(a) = &prior.metric else {
        return false;
    };
    if prior.rank == 0 {
        same_measurement(a, row)
    } else {
        a.end.is_none()
            && a.tokens_known() == row.tokens_known()
            && (a.input, a.output, a.cache_read, a.cache_write)
                == (row.input, row.output, row.cache_read, row.cache_write)
    }
}

fn zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub inserted: usize,
    pub updated: usize,
    pub duplicates: usize,
    #[serde(skip_serializing_if = "zero")]
    pub retired: usize,
    pub conflicts: usize,
    #[serde(skip)]
    pub(super) coverage_changed: bool,
}

impl Report {
    pub fn add(&mut self, db: &Connection, row: Entry) -> Result<()> {
        self.merge(db, &row).map(|_| ())
    }

    pub fn merge(&mut self, db: &Connection, row: &Entry) -> Result<Option<Entry>> {
        row.validate()?;
        if let Metric::Usage(u) = &row.metric {
            if let Some(mut marker) = retention::prior(db, &row.node, &u.app, &u.id)? {
                // Count towards a valid receipt for old senders. The marker
                // survives retries, a different timestamp and later revisions.
                self.duplicates += 1;
                self.retired += 1;
                if row.rank == 0
                    && row.native()
                    && !marker.native()
                    && let Metric::Retired(m) = &mut marker.metric
                {
                    m.native = true;
                    marker.validate()?;
                    marker.write(db)?;
                    self.coverage_changed = true;
                }
                return Ok(Some(marker));
            }
            retention::check_overlap(db, &row.node, u)?;
        }
        let mut canonical;
        let row = if let Metric::Usage(u) = &row.metric
            && u.id.starts_with("codex_session:")
            && let id = stored_id(db, &row.node, &u.app, &u.id)?
            && id != u.id
        {
            canonical = row.clone();
            if let Metric::Usage(u) = &mut canonical.metric {
                u.id = id;
            }
            &canonical
        } else {
            row
        };
        let prior = if let Some(mut prior) = lookup(db, row.key())? {
            // A native scan after import sees fewer fields than the original
            // ledger. A matching physical request and counts preserve its price.
            if row.rank == 0
                && let Metric::Usage(u) = &row.metric
                && replayed(&prior, u)
            {
                if row.native() && !prior.native() {
                    prior.native_history = true;
                    prior.validate()?;
                    prior.write(db)?;
                    self.coverage_changed = true;
                }
                self.duplicates += 1;
                return Ok(Some(prior));
            }
            if prior.metric == row.metric && prior.rank >= row.rank {
                self.duplicates += 1;
                return Ok(Some(prior));
            }
            // A revision reset is common on a different scanner generation.
            // A different measurement at an old revision needs review.
            let newer = match (&prior.metric, &row.metric) {
                (Metric::Usage(a), Metric::Usage(b)) if prior.rank == 0 && row.rank == 0 => {
                    b.revision > a.revision && preserves_origin(a, b)
                }
                _ => row.rank > prior.rank,
            };
            if !newer {
                self.conflicts += 1;
                return Ok(Some(prior));
            }
            self.updated += 1;
            Some(prior)
        } else {
            self.inserted += 1;
            None
        };
        if row.rank > 0 && prior.as_ref().is_some_and(Entry::native) {
            let mut accepted = row.clone();
            accepted.native_history = true;
            accepted.validate()?;
            accepted.write(db)?;
            self.coverage_changed = true;
        } else {
            row.write(db)?;
        }
        Ok(prior)
    }

    pub fn finish(&self, db: &Connection) -> Result<()> {
        if self.coverage_changed {
            retention::protect(db)?;
        }
        if self.inserted + self.updated > 0 || self.coverage_changed {
            bump(db)?;
        }
        Ok(())
    }
}

pub fn bump(db: &Connection) -> Result<()> {
    db.execute("UPDATE metadata SET stamp=lower(hex(randomblob(16)))", [])?;
    Ok(())
}

pub fn stamp(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT stamp FROM metadata", [], |r| r.get(0))?)
}

pub fn supported(db: &Connection) -> Result<()> {
    // Durable records, including retirement markers, live in entries.
    // A future authoritative table must extend the format first.
    let supported: bool = db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table'
         AND name NOT GLOB 'sqlite_*' AND name NOT IN
         ('metadata','entries','transfer','staged','restore_format'))",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        supported,
        "unsupported ledger tables, upgrade ledger tooling"
    );
    Ok(())
}

pub fn init(db: &Connection) -> Result<()> {
    db.busy_timeout(Duration::from_secs(10))?;
    // The database file becomes visible to readers before the first ingest.
    // No other connection may observe only half of the reporting schema.
    retention::register(db)?;
    let tx = db.unchecked_transaction()?;
    // Before v3 all daily rows represented covering legacy rollups.
    if tx
        .prepare(
            "SELECT 1 FROM sqlite_schema WHERE name='active_days' AND type='view'
        AND NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE name='retained_days' AND type='index')",
        )?
        .exists([])?
    {
        tx.execute_batch("DROP VIEW IF EXISTS reported; DROP VIEW active_days;")?;
    }
    tx.execute_batch(include_str!("schema.sql"))?;
    retention::require_coverage(&tx)?;
    tx.commit()?;
    Ok(())
}

#[derive(Deserialize)]
struct Batch {
    #[serde(default)]
    records: Vec<Usage>,
    #[serde(default)]
    observations: Vec<Observation>,
}

pub fn ingest(
    db: &Connection,
    node: &str,
    app: &str,
    allow_gateway: bool,
    input: Value,
) -> Result<Value> {
    let version = agentdrome_metrics::data_version(&input);
    let batch: Batch = serde_json::from_value(input)?;
    ensure!(
        allow_gateway || batch.records.iter().all(|row| row.source != "gateway"),
        "only an authorized sender can record gateway observations"
    );
    ensure!(
        batch.records.len() + batch.observations.len() <= 2000,
        "ingestion batch too large"
    );
    let mut report = Report::default();
    let metrics = batch
        .records
        .into_iter()
        .map(Box::new)
        .map(Metric::Usage)
        .chain(
            batch
                .observations
                .into_iter()
                .map(Box::new)
                .map(Metric::Quota),
        );
    let mut conflicts = Vec::new();
    for (index, metric) in metrics.enumerate() {
        let before = report.conflicts;
        let actual = match &metric {
            Metric::Usage(u) => &u.app,
            Metric::Quota(q) => &q.app,
            Metric::Retired(_) => anyhow::bail!("retention markers cannot be ingested"),
        };
        ensure!(
            app.is_empty() || app == actual,
            "unexpected application in batch"
        );
        report.add(
            db,
            Entry {
                node: node.to_owned(),
                rank: 0,
                native_history: false,
                metric,
            },
        )?;
        if report.conflicts > before {
            conflicts.push(index);
        }
    }
    report.finish(db)?;
    let mut result = json!(report);
    if version > 1 {
        result["data_version"] = json!(version);
    }
    if !conflicts.is_empty() {
        result["conflict_indices"] = json!(conflicts);
    }
    Ok(result)
}
