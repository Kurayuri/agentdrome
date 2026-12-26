//! One durable logical key per node, kind, application and source identifier.
//! Canonical entries retain displaced observations for reconciliation.
//! The reporting view is the only input to history and totals.
use agentdrome_metrics::{CostKind, Observation, Usage, text};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Usage(Box<Usage>),
    Quota(Observation),
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub node: String,
    /// 0 = native, 1 = switch, 2 = client ledger, 3 = committed central history.
    pub rank: u8,
    pub metric: Metric,
}

impl Entry {
    pub fn key(&self) -> (&str, &str, &str, &str) {
        let (kind, app, id) = match &self.metric {
            Metric::Usage(u) => ("usage", &u.app, &u.id),
            Metric::Quota(q) => ("quota", &q.app, &q.id),
        };
        (&self.node, kind, app, id)
    }
    pub fn validate(&self) -> Result<()> {
        text(&self.node)?;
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
        }
    }
    pub fn write(&self, db: &Connection) -> Result<()> {
        let (node, kind, app, id) = self.key();
        let (at, until, provider, model, origin, signature) = match &self.metric {
            Metric::Usage(u) => {
                let origin = match u.source.as_str() {
                    "gateway" if self.rank == 0 => "gateway",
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
        };
        db.prepare_cached("INSERT INTO entries(node,kind,app,id,at,until,provider,model,origin,signature,rank,body)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(node,kind,app,id) DO UPDATE SET at=excluded.at,until=excluded.until,
             provider=excluded.provider,model=excluded.model,origin=excluded.origin,
             signature=excluded.signature,rank=excluded.rank,body=excluded.body")?
            .execute(params![node,kind,app,id,at,until,provider,model,origin,signature,self.rank,serde_json::to_string(self)?])?;
        Ok(())
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub inserted: usize,
    pub updated: usize,
    pub duplicates: usize,
    pub conflicts: usize,
}

impl Report {
    pub fn add(&mut self, db: &Connection, row: Entry) -> Result<()> {
        row.validate()?;
        let old = db
            .prepare_cached(
                "SELECT body FROM entries WHERE node=?1 AND kind=?2 AND app=?3 AND id=?4",
            )?
            .query_row(row.key(), |r| r.get::<_, String>(0))
            .optional()?;
        if let Some(old) = old {
            let prior: Entry = serde_json::from_str(&old)?;
            if prior.metric == row.metric && prior.rank >= row.rank {
                self.duplicates += 1;
                return Ok(());
            }
            // A native scan after import sees fewer fields than the original
            // ledger. A matching physical request and counts preserve its price.
            if let (Metric::Usage(a), Metric::Usage(b)) = (&prior.metric, &row.metric)
                && prior.rank > 0
                && row.rank == 0
                && a.end.is_none()
                && (a.input, a.output, a.cache_read, a.cache_write)
                    == (b.input, b.output, b.cache_read, b.cache_write)
            {
                self.duplicates += 1;
                return Ok(());
            }
            let newer = match (&prior.metric, &row.metric) {
                (Metric::Usage(a), Metric::Usage(b)) if prior.rank == 0 && row.rank == 0 => {
                    if a.revision > b.revision {
                        self.duplicates += 1;
                        return Ok(());
                    }
                    let mut enriched = a.clone();
                    enriched.cost_kind = b.cost_kind;
                    enriched.cost_usd.clone_from(&b.cost_usd);
                    if b == &enriched && a.cost_kind != CostKind::Unknown {
                        self.duplicates += 1;
                        return Ok(());
                    }
                    b.revision > a.revision || b == &enriched
                }
                _ => row.rank > prior.rank,
            };
            if !newer {
                self.conflicts += 1;
                return Ok(());
            }
            self.updated += 1;
        } else {
            self.inserted += 1;
        }
        row.write(db)
    }

    pub fn finish(&self, db: &Connection) -> Result<()> {
        if self.inserted + self.updated > 0 {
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

pub fn init(db: &Connection) -> Result<()> {
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch(include_str!("schema.sql"))?;
    Ok(())
}

#[derive(Deserialize)]
struct Batch {
    #[serde(default)]
    records: Vec<Usage>,
    #[serde(default)]
    observations: Vec<Observation>,
}

pub fn ingest(db: &Connection, node: &str, app: &str, hub: bool, input: Value) -> Result<Value> {
    let batch: Batch = serde_json::from_value(input)?;
    ensure!(
        hub || batch.records.iter().all(|row| row.source != "gateway"),
        "only a hub can record gateway observations"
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
        .chain(batch.observations.into_iter().map(Metric::Quota));
    for metric in metrics {
        let actual = match &metric {
            Metric::Usage(u) => &u.app,
            Metric::Quota(q) => &q.app,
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
                metric,
            },
        )?;
    }
    report.finish(db)?;
    Ok(json!(report))
}
