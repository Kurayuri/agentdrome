//! Sender-local inbox for hub and on-device observations. No session cursor, prompts,
//! client credentials or upstream payloads enter this database.
use super::collect::{Invoke, price, receipt_conflicts};
use agentdrome_metrics::{CostKind, Evidence, Usage, text};
use agentdrome_plugin_sdk::{Call, Phase, Role};
use anyhow::{Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, time::Duration};

const LIMIT: usize = 50;
// Old aggregate receipts incremented every row in a mixed batch from 0
// to 1. A second conflict could only come from an isolated retry. Preserve
// that encoding across upgrades and queue migrations.
pub(crate) const CONFIRMED: i64 = 2;
pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS inbox (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        node TEXT NOT NULL, app TEXT NOT NULL, id TEXT NOT NULL,
        measurement TEXT NOT NULL, quoted TEXT, conflicts INTEGER NOT NULL DEFAULT 0,
        UNIQUE(node,app,id)
    );
    CREATE INDEX IF NOT EXISTS waiting ON inbox(app,node,conflicts,seq);
    CREATE TABLE IF NOT EXISTS blocked_v2 (seq INTEGER PRIMARY KEY);";

// A hub groups observations by the requesting peer. Other roles may only
// inspect and retry the current device's rows, even after a role change.
pub(crate) fn sender(req: &Call) -> Option<&str> {
    (req.role != Role::Hub).then_some(req.local_node.as_str())
}

pub fn health(dir: &Path, req: &Call, status: &mut Value) -> Result<()> {
    let path = dir.join("gateway.db");
    let mut counts = BTreeMap::new();
    if (req.role == Role::Hub || req.node == req.local_node)
        && let Some(db) = crate::queue::reader(&path)?
    {
        let mut query = db.prepare("SELECT node,count(*) FROM inbox WHERE app=?1 AND (?2 IS NULL OR node=?2) GROUP BY node")?;
        let mut rows = query.query((&req.app, sender(req)))?;
        while let Some(row) = rows.next()? {
            counts.insert(row.get::<_, String>(0)?, row.get::<_, u64>(1)?);
        }
        // Existing inboxes can be inspected before their first v2 write.
        let marked: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='blocked_v2')",
            [],
            |row| row.get(0),
        )?;
        if marked {
            let mut query = db.prepare(
                "SELECT DISTINCT node FROM inbox JOIN blocked_v2 USING(seq) WHERE app=?1 AND (?2 IS NULL OR node=?2) ORDER BY node",
            )?;
            let nodes = query
                .query_map((&req.app, sender(req)), |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !nodes.is_empty() {
                status["gateway_incompatible_nodes"] = json!(nodes);
            }
        }
    }
    status["gateway_pending"] = json!(counts.values().sum::<u64>());
    status["gateway_pending_by_node"] = json!(counts);
    Ok(())
}

fn measurement(req: &Call) -> Result<Usage> {
    let row: Usage = serde_json::from_value(req.input["record"].clone())?;
    row.validate()?;
    for field in [
        Some(&row.model),
        Some(&row.id),
        Some(&row.provider),
        row.request_model.as_ref(),
        row.pricing_model.as_ref(),
        row.tier.as_ref(),
        row.effort.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        ensure!(
            field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:/".contains(&b)),
            "invalid gateway identifier"
        );
    }
    if let Some(meta) = &row.metadata {
        for field in [
            &meta.source_ref,
            &meta.instance,
            &meta.account_ref,
            &meta.provider_ref,
            &meta.provider_revision,
            &meta.config_revision,
            &meta.request_id,
            &meta.request_tier,
            &meta.response_tier,
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                field
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b)),
                "invalid gateway reference"
            );
        }
        let success = meta.outcome.as_deref() == Some("success");
        let expected_tier = meta.response_tier.as_ref().or(meta.request_tier.as_ref());
        let expected_source = expected_tier.map(|_| {
            if meta.response_tier.is_some() {
                "response"
            } else {
                "request"
            }
        });
        ensure!(
            matches!(
                meta.outcome.as_deref(),
                Some("success" | "cancelled" | "failed" | "incomplete")
            ) && row.success_count == Some(u64::from(success))
                && row.status_code.is_none_or(|s| (100..600).contains(&s))
                && (!success || row.status_code.is_some_and(|s| (200..300).contains(&s)))
                && meta.evidence == Evidence::Verified
                && meta.account_ref.is_some()
                && meta.provider_ref.as_ref() == Some(&row.provider)
                && meta.provider_revision.is_some()
                && meta
                    .response_model
                    .as_ref()
                    .is_none_or(|actual| actual == &row.model)
                && expected_tier == row.tier.as_ref()
                && expected_source == row.tier_source.as_deref(),
            "inconsistent gateway metadata"
        );
    } else {
        // Preserve the old contract for v1 plugins and pending observations.
        ensure!(
            row.status_code.is_none_or(|s| (200..300).contains(&s))
                && row.tier_source.as_deref().is_none_or(|s| s == "response"),
            "invalid legacy gateway observation"
        );
    }
    ensure!(
        row.app == req.app
            && row.source == "gateway"
            && row.revision == 0
            && row
                .id
                .strip_prefix("gateway:")
                .is_some_and(|s| !s.is_empty())
            && row.end.is_none()
            && row.cost_kind == CostKind::Unknown
            && row.quote.is_none(),
        "invalid gateway observation"
    );
    Ok(row)
}

struct Pending {
    seq: i64,
    usage: Usage,
    quoted: bool,
}

fn pending(db: &Connection, req: &Call, record: Option<&Usage>) -> Result<Vec<Pending>> {
    if let Some(row) = record {
        let data = serde_json::to_string(row)?;
        let changed = db.execute(
            "INSERT INTO inbox(node,app,id,measurement) VALUES(?1,?2,?3,?4)
             ON CONFLICT(node,app,id) DO UPDATE SET measurement=excluded.measurement
             WHERE measurement=excluded.measurement",
            params![req.node, req.app, row.id, data],
        )?;
        ensure!(changed == 1, "gateway measurement ID conflict");
    }
    let mut stmt = db.prepare(
        "SELECT seq,coalesce(quoted,measurement),quoted IS NOT NULL,conflicts FROM inbox
         WHERE app=?1 AND node=?2 AND ((?3 IS NULL AND conflicts<?5) OR id=?3)
         ORDER BY conflicts,seq LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![
        req.app,
        req.node,
        record.map(|r| &r.id),
        LIMIT,
        CONFIRMED
    ])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        // Isolate each ambiguous row before accepting it or pausing it.
        if !items.is_empty() && row.get::<_, u64>(3)? > 0 {
            break;
        }
        items.push(Pending {
            seq: row.get(0)?,
            usage: serde_json::from_str(&row.get::<_, String>(1)?)?,
            quoted: row.get(2)?,
        });
    }
    Ok(items)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Delivered,
    Recheck,
    Conflict,
}

/// Do not act on any part of a malformed receipt. Older ledgers only
/// identify a conflict by position when the entire batch was a single row.
fn decisions(receipt: &Value, count: usize) -> Result<Vec<Decision>> {
    let disputed = receipt_conflicts(receipt, count)?;
    let mut actions = vec![Decision::Delivered; count];
    if let Some(raw) = receipt.get("conflict_indices") {
        let positions: Vec<usize> = serde_json::from_value(raw.clone())?;
        ensure!(
            positions.len() as u64 == disputed
                && positions.windows(2).all(|w| w[0] < w[1])
                && positions.last().is_none_or(|p| *p < count),
            "invalid gateway conflict positions"
        );
        for position in positions {
            actions[position] = Decision::Conflict;
        }
    } else if disputed > 0 {
        actions.fill(if count == 1 {
            Decision::Conflict
        } else {
            Decision::Recheck
        });
    }
    Ok(actions)
}

fn count_pending(db: &Connection, req: &Call) -> Result<u64> {
    Ok(db.query_row(
        "SELECT count(*) FROM inbox WHERE app=?1 AND node=?2",
        params![req.app, req.node],
        |r| r.get(0),
    )?)
}

fn prepare(db: &mut Connection, items: &mut [Pending], invoke: &mut Invoke<'_>) -> Result<()> {
    let mut records = items
        .iter()
        .filter(|item| !item.quoted)
        .map(|item| item.usage.clone())
        .collect::<Vec<_>>();
    if records.is_empty() {
        return Ok(());
    }
    // Failure to quote must not discard a successful upstream measurement.
    // Freeze the exact local attempt before sending it to a replaceable ledger.
    let priced = price(&mut records, invoke).is_ok();
    let tx = db.transaction()?;
    for (item, quote) in items.iter_mut().filter(|item| !item.quoted).zip(records) {
        if priced {
            item.usage = quote;
        }
        let changed = tx.execute(
            "UPDATE inbox SET quoted=?2 WHERE seq=?1 AND quoted IS NULL",
            params![item.seq, serde_json::to_string(&item.usage)?],
        )?;
        ensure!(changed == 1, "gateway delivery changed during pricing");
    }
    tx.commit()?;
    Ok(())
}

pub fn deliver(
    dir: &Path,
    req: &Call,
    mut invoke: impl FnMut(&str, Value) -> Result<Value>,
) -> Result<Value> {
    let local = !req.node.is_empty() && req.node == req.local_node;
    ensure!(
        (req.role == Role::Hub || local) && req.phase == Phase::Apply,
        "gateway delivery requires the actual sender"
    );
    text(&req.node)?;
    let single = match req.capability.as_str() {
        "telemetry.observe" => {
            let row = measurement(req)?;
            let marked_local =
                row.metadata.as_ref().and_then(|m| m.source_ref.as_deref()) == Some("proxy:local");
            // The original hub-only v1 contract had no origin metadata.
            let legacy_hub = req.role == Role::Hub && row.metadata.is_none();
            ensure!(
                legacy_hub || marked_local == local,
                "incorrect gateway origin"
            );
            Some(row)
        }
        "telemetry.flush" => None,
        _ => anyhow::bail!("invalid gateway operation"),
    };
    std::fs::create_dir_all(dir)?;
    let mut db = Connection::open(dir.join("gateway.db"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    let mut items = pending(&tx, req, single.as_ref())?;
    tx.commit()?;
    if items.is_empty() {
        let remaining = count_pending(&db, req)?;
        return Ok(json!({"status":if remaining == 0 {"ok"} else {"queued"},
            "attempted":0,"delivered":0,"pending":remaining}));
    }
    prepare(&mut db, &mut items, &mut invoke)?;
    let records = items.iter().map(|item| &item.usage).collect::<Vec<_>>();
    // The quote can itself introduce v2 fields. Verify the final frozen batch,
    // including mixed v1/v2 retries, before trusting counts from a legacy sink.
    let batch = json!({"records":records});
    let version = agentdrome_metrics::data_version(&batch);
    let mut incompatible = false;
    let ack = invoke("telemetry.ingest", batch).and_then(|reply| {
        incompatible = version > 1 && reply["data_version"] != version;
        ensure!(!incompatible, "upgrade local ledger");
        let actions = decisions(&reply, items.len())?;
        Ok((reply, actions))
    });
    let tx = db.transaction()?;
    let mut delivered = 0;
    if incompatible {
        for item in &items {
            tx.execute(
                "INSERT OR IGNORE INTO blocked_v2(seq) VALUES(?1)",
                [item.seq],
            )?;
        }
    } else if let Ok((_, actions)) = &ack {
        for (item, decision) in items.iter().zip(actions) {
            tx.execute("DELETE FROM blocked_v2 WHERE seq=?1", [item.seq])?;
            let key = (item.seq, &req.node, &req.app);
            let changed = match decision {
                Decision::Delivered => {
                    delivered += 1;
                    tx.execute("DELETE FROM inbox WHERE seq=?1 AND node=?2 AND app=?3", key)?
                }
                Decision::Recheck | Decision::Conflict => {
                    let state = if *decision == Decision::Recheck {
                        1
                    } else {
                        CONFIRMED
                    };
                    tx.execute(
                        "UPDATE inbox SET conflicts=?4 WHERE seq=?1 AND node=?2 AND app=?3",
                        (item.seq, &req.node, &req.app, state),
                    )?
                }
            };
            ensure!(changed == 1, "gateway batch changed before acknowledgement");
        }
    }
    let remaining = count_pending(&tx, req)?;
    tx.commit()?;
    let mut result = json!({"status":if delivered == items.len() {"ok"} else {"queued"},
        "attempted":items.len(),"delivered":delivered,"pending":remaining});
    if incompatible {
        result["error"] = json!("upgrade_local_ledger");
    }
    if single.is_some() {
        for key in ["inserted", "updated", "duplicates", "conflicts"] {
            result[key] = ack
                .as_ref()
                .map(|(a, _)| a[key].clone())
                .unwrap_or_else(|_| json!(0));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
