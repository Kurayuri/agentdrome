use crate::queue::{Prepared, Queue};
use agentdrome_metrics::{Observation, Usage};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

// Each usage page needs at most collect + quote + ingest. Keep room for
// quota under the host's 256-call and 90-second budgets. The persisted
// cursor makes stopping between pages safe, even on a slow disk.
const PAGE_SIZE: usize = 500;
pub(super) const MAX_PAGES: usize = 80;
const USAGE_BUDGET: Duration = Duration::from_secs(45);
pub(super) type Invoke<'a> = dyn FnMut(&str, Value) -> Result<Value> + 'a;

#[derive(Deserialize)]
struct Page {
    cursor: String,
    records: Vec<Usage>,
    has_more: bool,
    remaining: Option<u64>,
    #[serde(default)]
    deferred: u64,
}

fn usages(app: &str, cursor: Option<&str>, call: &mut Invoke<'_>) -> Result<Prepared> {
    let page: Page = serde_json::from_value(call(
        "usage.collect",
        json!({"cursor":cursor,"limit":PAGE_SIZE}),
    )?)?;
    ensure!(
        !page.cursor.is_empty() && page.cursor.len() <= 4096,
        "invalid collector cursor"
    );
    ensure!(
        !page.has_more || (!page.records.is_empty() && cursor != Some(page.cursor.as_str())),
        "collector did not advance"
    );
    ensure!(page.records.len() <= PAGE_SIZE, "oversized usage page");
    if let Some(remaining) = page.remaining {
        ensure!(
            (remaining > 0) == page.has_more && i64::try_from(remaining).is_ok(),
            "invalid remaining count"
        );
    }
    ensure!(
        i64::try_from(page.deferred).is_ok(),
        "invalid deferred count"
    );
    for row in &page.records {
        row.validate()?;
        ensure!(
            row.app == app
                && row.end.is_none()
                && row.source != "gateway"
                && !row.id.starts_with("gateway:"),
            "invalid usage target"
        );
    }
    let mut records = page.records;
    if !records.is_empty() {
        price(&mut records, call)?;
    }
    Ok(Prepared {
        hub_id: None,
        cursor: Some(page.cursor),
        count: records.len(),
        batch: json!({"records":records}),
        more: page.has_more,
        remaining: page.remaining,
        deferred: page.deferred,
    })
}

pub(super) fn price(records: &mut [Usage], call: &mut Invoke<'_>) -> Result<()> {
    let mut quoted = call("pricing.quote", json!({"records":records}))?;
    let prices: Vec<Usage> = serde_json::from_value(quoted["records"].take())?;
    ensure!(prices.len() == records.len(), "missing price records");
    for (row, price) in records.iter_mut().zip(prices) {
        price.validate()?;
        if row.cost_usd.is_none() {
            row.cost_kind = price.cost_kind;
            row.cost_usd.clone_from(&price.cost_usd);
        }
        ensure!(*row == price, "pricing modified immutable usage fields");
    }
    Ok(())
}

fn quota(app: &str, call: &mut Invoke<'_>) -> Result<Prepared> {
    let sample: Observation = serde_json::from_value(call("quota.collect", json!({}))?)?;
    sample.validate()?;
    ensure!(
        sample.app == app && sample.status == "ok" && !sample.metrics.is_empty(),
        "quota unavailable"
    );
    Ok(Prepared {
        hub_id: None,
        cursor: None,
        count: 1,
        batch: json!({"observations":[sample]}),
        more: false,
        remaining: None,
        deferred: 0,
    })
}

fn receipt_conflicts(value: &Value, count: usize) -> Result<u64> {
    let mut seen = 0u64;
    for key in ["inserted", "duplicates", "updated", "conflicts"] {
        seen = seen
            .checked_add(
                value[key]
                    .as_u64()
                    .context("invalid ingestion acknowledgement")?,
            )
            .context("invalid ingestion count")?;
    }
    ensure!(seen == count as u64, "incomplete ingestion acknowledgement");
    value["conflicts"]
        .as_u64()
        .context("invalid conflict count")
}

pub(super) fn check_ack(value: &Value, count: usize) -> Result<()> {
    ensure!(receipt_conflicts(value, count)? == 0, "ingestion conflict");
    Ok(())
}

fn lane(queue: &mut Queue, lane: &str, call: &mut Invoke<'_>) -> Result<Value> {
    let start = Instant::now();
    let mut count = 0usize;
    let mut batches = 0;
    let mut conflicts = 0u64;
    let mut more = false;
    let mut remaining = None;
    let mut deferred = 0;
    let mut error = None;
    for _ in 0..MAX_PAGES {
        let (cursor, prior) = queue.state(lane)?;
        let item = if let Some(item) = prior {
            item
        } else {
            let result = if lane == "usage" {
                usages(&queue.app, cursor.as_deref(), call)
            } else {
                quota(&queue.app, call)
            };
            let Ok(mut item) = result else {
                error = Some(if lane == "usage" {
                    "usage_collect_or_price_failed"
                } else {
                    "quota_unavailable"
                });
                break;
            };
            queue.stage(lane, &mut item)?;
            item
        };
        let ack = call("telemetry.ingest", item.batch.clone());
        let Ok(disputed) = ack.and_then(|reply| receipt_conflicts(&reply, item.count)) else {
            error = Some(if lane == "usage" {
                "usage_ingest_failed"
            } else {
                "quota_ingest_failed"
            });
            break;
        };
        if disputed > 0 {
            // An aggregate receipt does not identify which rows were rejected.
            // Keep the exact batch for reconciliation, without advancing its
            // cursor or publishing an unacknowledged batch to the hub.
            conflicts = disputed;
            error = Some(if lane == "usage" {
                "usage_ingest_conflict"
            } else {
                "quota_ingest_conflict"
            });
            break;
        }
        queue.commit(lane, &item)?;
        batches += 1;
        count += item.count;
        more = item.more;
        remaining = item.remaining;
        deferred = item.deferred;
        if !more || start.elapsed() >= USAGE_BUDGET {
            break;
        }
    }
    let mut result = json!({"status":"ok","batches":batches,"conflicts":conflicts});
    if lane == "usage" {
        result["records"] = json!(count);
        result["has_more"] = json!(more);
        if let Some(n) = remaining {
            result["remaining"] = json!(n);
        }
        result["deferred"] = json!(deferred);
    } else {
        result["observations"] = json!(count);
    }
    if let Some(code) = error {
        queue.failed(lane, code)?;
        result["status"] = json!("failed");
        result["error"] = json!(code);
    }
    Ok(result)
}

pub fn sync(
    queue: &mut Queue,
    usage: bool,
    quota: bool,
    mut call: impl FnMut(&str, Value) -> Result<Value>,
) -> Result<Value> {
    let mut result = json!({"app":queue.app});
    let (mut success, mut failure) = (false, false);
    for (key, enabled) in [("usage", usage), ("quota", quota)] {
        if !enabled {
            result[key] = json!({"status":"disabled"});
            continue;
        }
        let status = lane(queue, key, &mut call)?;
        success |= status["status"] == "ok" || status["batches"].as_u64().is_some_and(|n| n > 0);
        failure |= status["status"] == "failed";
        result[key] = status;
    }
    result["status"] = json!(if !failure {
        "ok"
    } else if success {
        "partial"
    } else {
        "failed"
    });
    result["pending"] = json!(queue.count()?);
    Ok(result)
}
