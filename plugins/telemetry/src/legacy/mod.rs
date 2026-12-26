//! One-way importer. Only metering columns from ordinary tables in closed
//! SQLite snapshots are projected. No provider configuration or account rows.
mod rows;
use crate::{
    ledger::{self, Entry, Metric, Report},
    query::{self, Filter, Total},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    path: PathBuf,
    node: Option<String>,
    #[serde(default)]
    node_map: BTreeMap<String, String>,
    utc_offset_minutes: Option<i32>,
}

struct Snapshot {
    source: Source,
    db: Connection,
    tables: HashSet<String>,
    rank: u8,
}

impl Snapshot {
    fn open(source: Source) -> Result<Self> {
        let db = readonly(&source.path)
            .context("use a closed SQLite backup without WAL or journal sidecars")?;
        let tables = db
            .prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table'")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let central = tables.contains("usage_events")
            || tables.contains("usage_daily_snapshots")
            || (tables.contains("quota_observations")
                && columns(&db, "quota_observations")?.contains("node_id"));
        ensure!(
            central
                || [
                    "proxy_request_logs",
                    "usage_daily_rollups",
                    "quota_observations"
                ]
                .iter()
                .any(|t| tables.contains(*t)),
            "unrecognized metering snapshot"
        );
        let rank = if central {
            3
        } else if tables.contains("ledger_meta")
            || tables.contains("quota_observations")
            || (tables.contains("proxy_request_logs")
                && columns(&db, "proxy_request_logs")?.contains("last_collector"))
        {
            2
        } else {
            1
        };
        ensure!(
            !central || source.node.is_none(),
            "use node_map for a central snapshot"
        );
        ensure!(
            central || source.node_map.is_empty(),
            "use node for a single-node snapshot"
        );
        ensure!(
            source
                .utc_offset_minutes
                .is_none_or(|n| (-840..=840).contains(&n)),
            "invalid day offset"
        );
        Ok(Self {
            source,
            db,
            tables,
            rank,
        })
    }

    fn node(&self, host: &str, original: Option<String>) -> Result<String> {
        if self.rank == 3 {
            let id = original.context("missing legacy node ID")?;
            Ok(self.source.node_map.get(&id).cloned().unwrap_or(id))
        } else {
            Ok(self.source.node.clone().unwrap_or_else(|| host.to_owned()))
        }
    }
}

fn readonly(path: &Path) -> Result<Connection> {
    let path = path.canonicalize()?;
    ensure!(path.is_file(), "snapshot must be a regular file");
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        ensure!(
            !PathBuf::from(sidecar).try_exists()?,
            "snapshot has live sidecars"
        );
    }
    let escaped = path
        .to_str()
        .context("snapshot path must be UTF-8")?
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    let db = Connection::open_with_flags(
        format!("file:{escaped}?mode=ro&immutable=1"),
        OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(check == "ok", "invalid snapshot");
    Ok(db)
}

fn columns(db: &Connection, table: &str) -> Result<HashSet<String>> {
    Ok(db
        .prepare("SELECT name FROM pragma_table_info(?1)")?
        .query_map([table], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn import(db: &Connection, host: &str, input: Value, dry_run: bool) -> Result<Value> {
    let sources: Vec<Source> =
        serde_json::from_value(input.get("sources").cloned().context("missing sources")?)?;
    ensure!(
        (1..=32).contains(&sources.len()),
        "expected 1..32 snapshots"
    );
    let mut input = sources
        .into_iter()
        .map(Snapshot::open)
        .collect::<Result<Vec<_>>>()?;
    input.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.rank));
    let before = query::summary(db, &Filter::default(), false)?;
    let mut hash = Sha256::new();
    hash.update(ledger::stamp(db)?);
    let mut report = Report::default();
    let mut checks = Vec::new();
    for snapshot in input {
        let mut totals = Total::default();
        let mut observations = 0usize;
        let mut count = 0usize;
        let mut accept = |entry: Entry| -> Result<()> {
            entry.validate()?;
            match &entry.metric {
                Metric::Usage(u) => totals.add(u)?,
                Metric::Quota(_) => observations += 1,
            }
            count += 1;
            hash.update(serde_json::to_vec(&entry)?);
            report.add(db, entry)
        };
        for (table, daily) in [
            ("usage_events", false),
            ("usage_daily_snapshots", true),
            ("proxy_request_logs", false),
            ("usage_daily_rollups", true),
        ] {
            if snapshot.tables.contains(table) {
                rows::usage(&snapshot, host, table, daily, &mut accept)?;
            }
        }
        if snapshot.tables.contains("quota_observations") {
            ensure!(
                snapshot.tables.contains("quota_metrics"),
                "quota metrics table missing"
            );
            rows::quota(&snapshot, host, &mut accept)?;
        }
        checks.push(json!({"rank":snapshot.rank,"rows":count,"observations":observations,"usage":totals.value()}));
    }
    let after = query::summary(db, &Filter::default(), false)?;
    let excluded: usize = db.query_row(
        "SELECT (SELECT count(*) FROM entries WHERE origin <> 'gateway')
               -(SELECT count(*) FROM reported WHERE origin <> 'gateway')",
        [],
        |r| r.get(0),
    )?;
    let observations: usize =
        db.query_row("SELECT count(*) FROM entries WHERE kind='quota'", [], |r| {
            r.get(0)
        })?;
    hash.update(serde_json::to_vec(&(
        &before,
        &after,
        &checks,
        &report,
        excluded,
        observations,
    ))?);
    report.finish(db)?;
    let mut result = json!(report);
    result["sources"] = json!(checks);
    result["before"] = before;
    result["after"] = after;
    result["excluded"] = json!(excluded);
    result["observations"] = json!(observations);
    result["dry_run"] = json!(dry_run);
    result["receipt"] = json!(format!("{:x}", hash.finalize()));
    Ok(result)
}
