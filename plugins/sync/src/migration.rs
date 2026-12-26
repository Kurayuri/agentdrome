//! Transfer the complete local journal, including its original pairing, opaque
//! cursors and delivery IDs. The host serializes mutations and keeps the old
//! implementation serving reads until the destination has been read back.
mod tables;
use crate::{gateway, queue};
use agentdrome_plugin_sdk::{Call, Phase, migration};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const SCHEMA: u64 = 1;
const FEATURE: &str = "paired-queue-v1";

fn read(path: &Path) -> Result<Connection> {
    let db = if path.try_exists()? {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
    } else {
        Connection::open_in_memory()?
    };
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

fn export(dir: &Path, input: &Value, node: &str) -> Result<Value> {
    let delivery = read(&dir.join("delivery.db"))?;
    let observed = read(&dir.join("gateway.db"))?;
    let mut rows = tables::collect(&delivery, "main", false, node)?;
    rows.extend(tables::collect(&observed, "main", true, node)?);
    // Count logical records (including historical sequences), even when
    // a stored collector page needs several physical transport rows.
    let mut counts = json!({});
    if input["cursor"].is_null() {
        for row in &rows {
            let name = if row.get("sequence").is_some() {
                "sequences"
            } else {
                row["table"].as_str().context("missing queue table")?
            };
            counts[name] = json!(counts[name].as_u64().unwrap_or(0) + 1);
        }
    }
    let logical = rows.len();
    let rows = migration::fragment(rows)?;
    let mut page = migration::export(SCHEMA, &rows, input)?;
    if page["offset"] == 0 {
        let mut required = vec![FEATURE];
        if rows.len() != logical {
            required.push(migration::FRAGMENT_FEATURE);
        }
        page["migration"] = json!({"required":required,
            "supports":[FEATURE,migration::FRAGMENT_FEATURE],"summary":counts});
    }
    Ok(page)
}

fn restore(dir: &Path, page: &Value, node: &str) -> Result<Value> {
    let delivery = dir.join("delivery.db");
    let observed = dir.join("gateway.db");
    let mut db = Connection::open(&delivery)?;
    db.busy_timeout(Duration::from_secs(5))?;
    {
        let db = Connection::open(&observed)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(gateway::SCHEMA)?;
    }
    db.execute(
        "ATTACH DATABASE ?1 AS observed",
        [observed.to_str().context("invalid queue path")?],
    )?;
    // SQLite's super-journal guarantees all-or-nothing publication across
    // attached files only when both stores use durable rollback journals.
    for schema in ["main", "observed"] {
        let mode: String =
            db.query_row(&format!("PRAGMA {schema}.journal_mode"), [], |r| r.get(0))?;
        ensure!(
            matches!(mode.as_str(), "delete" | "truncate" | "persist"),
            "queue transfer requires rollback journals"
        );
        db.execute_batch(&format!("PRAGMA {schema}.synchronous=FULL"))?;
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    queue::initialize(&tx)?;
    let snapshot = || -> Result<String> {
        let mut rows = tables::collect(&tx, "main", false, node)?;
        rows.extend(tables::collect(&tx, "observed", true, node)?);
        migration::snapshot(SCHEMA, &migration::fragment(rows)?)
    };
    let before = snapshot()?;
    let result = migration::restore(&dir.join("transfer"), SCHEMA, &before, page, |rows| {
        tables::replace(&tx, &migration::reassemble(rows)?, node)?;
        snapshot()
    })?;
    tx.commit()?;
    Ok(result)
}

pub(super) fn transfer(dir: &Path, call: &Call) -> Result<Value> {
    ensure!(
        !call.node.is_empty() && call.node == call.local_node && call.app.is_empty(),
        "only transfer a local queue"
    );
    match (&*call.capability, &call.phase) {
        ("delivery.export", Phase::Query) => export(dir, &call.input, &call.node),
        ("delivery.restore", Phase::Apply) => restore(dir, &call.input["page"], &call.node),
        _ => anyhow::bail!("invalid transfer phase"),
    }
}
