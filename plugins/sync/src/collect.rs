use crate::queue::{Checkpoint, Comparison, Prepared, Queue};
use agentdrome_metrics::{Observation, Usage};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashSet;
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
    source_id: Option<String>,
    coverage: Option<String>,
    managed_profiles: Option<u64>,
    generation: Option<String>,
    cursor_version: Option<u64>,
    cursor: String,
    records: Vec<Usage>,
    has_more: bool,
    remaining: Option<u64>,
    #[serde(default)]
    deferred: u64,
}

pub(super) fn event_key(row: &Value) -> Result<Cow<'_, str>> {
    let id = row["id"].as_str().context("missing event ID")?;
    Ok(agentdrome_metrics::observed::supplement_ref(id).map_or(Cow::Borrowed(id), Cow::Owned))
}

fn usages(queue: &Queue, cursor: Option<&str>, call: &mut Invoke<'_>) -> Result<Prepared> {
    let old = queue.checkpoint()?;
    let cursor = cursor.filter(|_| {
        old.as_ref().map_or(queue.collector.is_none(), |c| {
            c.compatible(queue.collector.as_ref())
        })
    });
    let mut page = scan(queue, cursor, call)?;
    // A collector may lose its cache without changing its binary or cursor
    // format. Restart at the beginning instead of accepting a foreign offset.
    if cursor.is_some()
        && let (Some(prior), Some(new)) = (&old, &page.checkpoint)
        && (prior.generation != new.generation
            || prior.source_id != new.source_id
            || prior.cursor_version != new.cursor_version)
    {
        page = scan(queue, None, call)?;
    }
    // A lost receipt replays the entire page. Two revisions of one event
    // could conflict on replay after the newer one was committed. A later
    // page can still correct an earlier one, in delivery order.
    let records = page.batch["records"]
        .as_array()
        .context("missing records")?;
    let mut seen = HashSet::with_capacity(records.len());
    for record in records {
        let key = event_key(record)?;
        ensure!(seen.insert(key), "duplicate event in usage page");
    }
    Ok(page)
}

pub(super) fn scan(queue: &Queue, cursor: Option<&str>, call: &mut Invoke<'_>) -> Result<Prepared> {
    let page: Page = serde_json::from_value(call(
        "usage.collect",
        json!({"cursor":cursor,"limit":PAGE_SIZE}),
    )?)?;
    let checkpoint = Checkpoint::new(
        queue.collector.clone(),
        &queue.app,
        page.source_id.clone(),
        page.generation.clone(),
        page.cursor_version,
    )?;
    prepare_page(&queue.app, cursor, page, checkpoint, call)
}

fn prepare_page(
    app: &str,
    cursor: Option<&str>,
    page: Page,
    checkpoint: Checkpoint,
    call: &mut Invoke<'_>,
) -> Result<Prepared> {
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
        skip_upload: vec![],
        coverage: page
            .coverage
            .filter(|s| {
                matches!(
                    s.as_str(),
                    "complete" | "roots_only" | "partial" | "unavailable" | "default_only"
                )
            })
            .map(|state| crate::queue::Coverage {
                state,
                profiles: page.managed_profiles.filter(|n| *n <= i64::MAX as u64),
            }),
        hub_id: None,
        cursor: Some(page.cursor),
        checkpoint: Some(checkpoint),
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
        row.accept_quote(price)?;
    }
    Ok(())
}

fn quota(queue: &Queue, call: &mut Invoke<'_>) -> Result<Prepared> {
    let sample: Observation = serde_json::from_value(call("quota.collect", json!({}))?)?;
    crate::quota::check_current(queue, &sample)?;
    Ok(Prepared {
        skip_upload: vec![],
        coverage: None,
        hub_id: None,
        cursor: None,
        checkpoint: None,
        count: 1,
        batch: json!({"observations":[sample]}),
        more: false,
        remaining: None,
        deferred: 0,
    })
}

fn confirm_page(value: &Value, item: &Prepared) -> Result<(u64, Vec<usize>)> {
    let version = agentdrome_metrics::data_version(&item.batch);
    ensure!(
        version == 1 || value["data_version"] == version,
        "upgrade local ledger"
    );
    let count = receipt_conflicts(value, item.count)?;
    let indices: Vec<usize> = if let Some(positions) = value.get("conflict_indices") {
        let indices: Vec<usize> = serde_json::from_value(positions.clone())?;
        ensure!(
            indices.len() as u64 == count,
            "incomplete conflict positions"
        );
        indices
    } else {
        Vec::new()
    };
    Ok((count, indices))
}

pub(super) fn receipt_conflicts(value: &Value, count: usize) -> Result<u64> {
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
    ensure!(
        value
            .get("conflict_indices")
            .is_none_or(|positions| positions.as_array().is_some_and(Vec::is_empty)),
        "invalid conflict positions"
    );
    Ok(())
}

pub fn resume(queue: &mut Queue, lane: &str, call: &mut Invoke<'_>) -> Result<Value> {
    let Some(item) = queue.state(lane)?.1 else {
        return Ok(json!({"status":"empty"}));
    };
    let reply = call("telemetry.ingest", item.batch.clone())?;
    let (count, indices) = confirm_page(&reply, &item)?;
    if count > 0 && indices.is_empty() {
        queue.failed(lane, "staged_ingest_conflict")?;
        return Ok(json!({"status":"conflict"}));
    }
    queue.settle(lane, &item, &indices)?;
    Ok(json!({"status":if count==0{"ok"}else{"conflict"},"count":item.count-indices.len()}))
}

fn lane(queue: &mut Queue, lane: &str, call: &mut Invoke<'_>) -> Result<Value> {
    let start = Instant::now();
    let mut count = 0usize;
    let mut batches = 0;
    let mut conflicts = 0u64;
    let mut isolated = 0;
    let mut more = false;
    let mut remaining = None;
    let mut deferred = 0;
    let mut error = None;
    // A paired usage page can additionally need a pre-ingest lookup.
    let pages =
        if lane == "usage" && queue.comparison == Comparison::Available && queue.hub_id.is_some() {
            60
        } else {
            MAX_PAGES
        };
    for _ in 0..pages {
        let (cursor, prior) = queue.state(lane)?;
        let item = if let Some(item) = prior {
            item
        } else {
            if lane == "usage" && queue.requires_review()? {
                error = Some("binding_review_required");
                break;
            }
            let result = if lane == "usage" {
                queue.scanning(true)?;
                let result = usages(queue, cursor.as_deref(), call);
                queue.scanning(false)?;
                result
            } else {
                quota(queue, call)
            };
            let Ok(mut item) = result else {
                error = Some(if lane == "usage" {
                    "usage_collect_or_price_failed"
                } else {
                    "quota_unavailable"
                });
                break;
            };
            if lane == "usage"
                && queue.hub_id.is_some()
                && item.count > 0
                && queue.comparison != Comparison::Legacy
            {
                // A replay may belong to an earlier hub or a standalone home.
                // Without this lookup a rescan would silently create a fresh
                // batch for the current recipient. Leave the cursor untouched.
                if queue.comparison == Comparison::Unavailable {
                    error = Some("usage_compare_unavailable");
                    break;
                }
                let checked = call("telemetry.compare", item.batch.clone()).and_then(|v| {
                    let indices: Vec<usize> = serde_json::from_value(v["replayed"].clone())?;
                    ensure!(
                        indices.len() as u64
                            == v["unchanged"].as_u64().context("invalid comparison")?
                            && indices.windows(2).all(|w| w[0] < w[1])
                            && indices.last().is_none_or(|i| *i < item.count),
                        "invalid replay indices"
                    );
                    Ok(indices)
                });
                let Ok(indices) = checked else {
                    error = Some("usage_compare_failed");
                    break;
                };
                item.skip_upload = indices;
            }
            queue.stage(lane, &mut item)?;
            item
        };
        let ack = call("telemetry.ingest", item.batch.clone());
        let Ok((disputed, indices)) = ack.and_then(|reply| confirm_page(&reply, &item)) else {
            error = Some(if lane == "usage" {
                "usage_ingest_failed"
            } else {
                "quota_ingest_failed"
            });
            break;
        };
        conflicts += disputed;
        if disputed > 0 && indices.is_empty() {
            // An aggregate receipt does not identify which rows were rejected.
            // Keep the exact batch for reconciliation, without advancing its
            // cursor or publishing an unacknowledged batch to the hub.
            error = Some(if lane == "usage" {
                "usage_ingest_conflict"
            } else {
                "quota_ingest_conflict"
            });
            break;
        }
        if indices.is_empty() {
            queue.commit(lane, &item)?;
        } else {
            queue.settle(lane, &item, &indices)?;
            isolated += indices.len();
        }
        batches += 1;
        count += item.count - indices.len();
        more = item.more;
        remaining = item.remaining;
        deferred = item.deferred;
        if let Some(code) = item.measurement_error(lane) {
            error = Some(code);
            break;
        }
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
    if isolated > 0 {
        result["status"] = json!("partial");
        result["quarantined"] = json!(isolated);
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
        success |= status["status"] == "ok"
            || (key == "usage" && status["batches"].as_u64().is_some_and(|n| n > 0));
        failure |= status["status"] == "failed" || status["status"] == "partial";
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
