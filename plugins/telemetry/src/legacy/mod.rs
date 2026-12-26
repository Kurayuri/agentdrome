//! One-way importer. Only metering columns from ordinary tables in closed
//! SQLite snapshots are projected. No provider configuration or account rows.
mod audit;
mod review;
mod rows;
mod verify;
use crate::{
    ledger::{self, Report},
    query::{self, Filter},
};
use agentdrome_metrics::text;
use agentdrome_plugin_sdk::{Capability, Effect, Visibility};
use anyhow::{Context, Result, ensure};
pub use audit::{exclusions, exclusions_capability};
use review::{Check, Page, Review, ReviewPages};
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
    index: usize,
    source: Source,
    db: Connection,
    tables: HashSet<String>,
    rank: u8,
}

impl Snapshot {
    fn open(index: usize, source: Source) -> Result<Self> {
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
        if let Some(node) = &source.node {
            text(node)?;
        }
        for (old, new) in &source.node_map {
            text(old)?;
            text(new)?;
        }
        Ok(Self {
            index,
            source,
            db,
            tables,
            rank,
        })
    }

    fn node(&self, host: &str, original: Option<&str>) -> Result<String> {
        if self.rank == 3 {
            let id = original.context("missing legacy node ID")?;
            text(id)?;
            Ok(self
                .source
                .node_map
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_owned()))
        } else {
            Ok(self.source.node.clone().unwrap_or_else(|| host.to_owned()))
        }
    }
}

fn readonly(path: &Path) -> Result<Connection> {
    ensure!(
        path.is_absolute() && path.symlink_metadata().is_ok_and(|meta| meta.is_file()),
        "use an absolute path to a regular snapshot file"
    );
    let path = path.canonicalize()?;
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
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")?;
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

pub fn capability() -> Capability {
    Capability::new("telemetry.import", "导入旧账本", Effect::Write)
        .resource("ledger").visibility(Visibility::Local)
        .description("读取一致的 SQLite 快照。预览节点映射、费用、配额和冲突。分页只影响展示，确认后导入全部来源。")
        .input(json!({"type":"object","required":["sources"],"additionalProperties":false,"properties":{
             "sources":{"type":"array","minItems":1,"maxItems":32,
             "items":{"type":"object","required":["path"],"additionalProperties":false,
             "properties":{"path":{"type":"string"},"node":{"type":"string"},"node_map":{"type":"object"},
             "utc_offset_minutes":{"type":"integer","minimum":-840,"maximum":840}}}},
             "dry_run":{"type":"boolean"},
             "review":{"type":"string","enum":["changes","conflicts","duplicates","all"],"default":"changes"},
             "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
             "offset":{"type":"integer","minimum":0,"default":0},
             "mapping_offset":{"type":"integer","minimum":0,"default":0},
             "excluded_offset":{"type":"integer","minimum":0,"default":0}}}))
        .output(json!({"type":"object","required":["sources","before","after","mappings",
            "decisions","excluded","excluded_rows","receipt","inserted","updated","duplicates","conflicts","verified"]}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    sources: Vec<Source>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    review: Review,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    mapping_offset: usize,
    #[serde(default)]
    excluded_offset: usize,
}

fn counts(db: &Connection) -> Result<(usize, usize)> {
    Ok(db.query_row(
        "SELECT (SELECT count(*) FROM entries WHERE kind='quota'),
               (SELECT count(*) FROM entries WHERE kind='usage' AND origin <> 'gateway')
               -(SELECT count(*) FROM reported WHERE kind='usage' AND origin <> 'gateway')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn merge(
    db: &Connection,
    host: &str,
    snapshot: &Snapshot,
    report: &mut Report,
    pages: &mut ReviewPages,
) -> Result<Value> {
    let mut check = Check::default();
    let mut accept = |row| check.merge(db, snapshot.index, row, pages);
    for (table, daily) in [
        ("usage_events", false),
        ("usage_daily_snapshots", true),
        ("proxy_request_logs", false),
        ("usage_daily_rollups", true),
    ] {
        if snapshot.tables.contains(table) {
            rows::usage(snapshot, host, table, daily, &mut accept)
                .with_context(|| format!("cannot import {table}"))?;
        }
    }
    if snapshot.tables.contains("quota_observations") {
        ensure!(
            snapshot.tables.contains("quota_metrics"),
            "quota metrics table missing"
        );
        rows::quota(snapshot, host, &mut accept).context("cannot import quota observations")?;
    }
    Ok(check.finish(snapshot, report, &mut pages.mappings))
}

pub fn import(db: &Connection, host: &str, input: Value, dry_run: bool) -> Result<Value> {
    let request: Request = serde_json::from_value(input.clone())?;
    ensure!(
        dry_run || !request.dry_run,
        "dry run cannot write to the ledger"
    );
    ensure!(
        (1..=32).contains(&request.sources.len()),
        "expected 1..32 snapshots"
    );
    let limit = request.limit.unwrap_or(25);
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let mut snapshots = request
        .sources
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            Snapshot::open(i + 1, s).with_context(|| format!("cannot open source {}", i + 1))
        })
        .collect::<Result<Vec<_>>>()?;
    snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.rank));
    let stamp = ledger::stamp(db)?;
    let before = query::summary(db, &Filter::default(), false)?;
    let (observations_before, excluded_before) = counts(db)?;
    let previous_rows = verify::begin(db)?;
    let mut report = Report::default();
    let mut pages = ReviewPages {
        decisions: Page::new(request.offset, limit),
        mappings: Page::new(request.mapping_offset, limit),
        review: request.review,
    };
    let mut checks = Vec::new();
    for snapshot in snapshots {
        checks.push(
            merge(db, host, &snapshot, &mut report, &mut pages).with_context(|| {
                format!(
                    "source {} failed; check the snapshot and retry the complete batch",
                    snapshot.index
                )
            })?,
        );
    }
    report.finish(db)?;
    let verified = verify::finish(db, previous_rows, report.inserted)?;
    let after = query::summary(db, &Filter::default(), false)?;
    let (observations, excluded) = counts(db)?;
    let excluded_rows = if request.excluded_offset < excluded {
        let mut rows = exclusions(db, json!({"limit":limit,"offset":request.excluded_offset}))?;
        // Scratch imports and real writes receive different random stamps.
        rows.as_object_mut().unwrap().remove("stamp");
        rows
    } else {
        json!({"items":[],"has_more":false,"next_offset":null})
    };
    let mut result = json!(report);
    result["sources"] = json!(checks);
    result["verified"] = json!(verified);
    result["review"] = json!(pages.review);
    result["decisions"] = pages.decisions.into_value();
    result["mappings"] = pages.mappings.into_value();
    result["before"] = before;
    result["after"] = after;
    result["excluded_before"] = json!(excluded_before);
    result["excluded"] = json!(excluded);
    result["excluded_rows"] = excluded_rows;
    result["observations_before"] = json!(observations_before);
    result["observations"] = json!(observations);
    result["retry"] = json!(
        "中断后使用相同快照与映射重新预演。已写入的相同记录会跳过，冲突记录请核对来源优先级。"
    );
    // Bind the whole batch, including off-page rows through each projection
    // digest. The ledger stamp also detects changes outside this report.
    let receipt = Sha256::digest(serde_json::to_vec(&(&stamp, &input, &result))?);
    result["receipt"] = json!(format!("{receipt:x}"));
    result["dry_run"] = json!(dry_run);
    Ok(result)
}

#[cfg(test)]
mod tests;
