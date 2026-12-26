//! A draft binding can rebuild its own scanner cache. It cannot write to the
//! ledger, commit a cursor, or publish a new outbox entry during review.
use crate::{
    collect::{self, Invoke, MAX_PAGES},
    queue::Queue,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub fn review(queue: &Queue, expected: &str, call: &mut Invoke<'_>) -> Result<Value> {
    let collector = queue
        .collector
        .as_ref()
        .context("candidate is not routable")?;
    ensure!(
        collector.id == expected,
        "check the effective collector binding"
    );
    let prior = queue.checkpoint()?;
    if queue.state("usage")?.1.is_some() {
        return Ok(
            json!({"safe":false,"reason":"staged_batch","previous":prior,
            "message":"先在原绑定下完成暂存批次的入账，再切换采集器。"}),
        );
    }
    let mut cursor = None;
    let mut checked = None;
    let mut seen = HashSet::new();
    let mut digest = Sha256::new();
    let mut totals = json!({"native_matches":0,"new":0,"unchanged":0,"conflicts":0,"higher_revisions":0,"price_differences":0});
    let mut gap = false;
    let mut full = false;
    let mut deferred = 0;
    let mut revision = None;
    for _ in 0..MAX_PAGES {
        let page = collect::scan(queue, cursor.as_deref(), call)?;
        if checked.is_some() {
            ensure!(
                checked == page.checkpoint,
                "scanner changed generation during review"
            );
        } else {
            checked = page.checkpoint
        }
        for row in page.batch["records"]
            .as_array()
            .context("invalid records")?
        {
            let key = row["id"].as_str().context("missing event ID")?;
            // The ledger accepts the old transcript key and its opaque
            // replacement interchangeably. Both must count as a single
            // physical event across all pages of a candidate scan.
            let identity =
                agentdrome_metrics::observed::supplement_ref(key).unwrap_or_else(|| key.to_owned());
            if !seen.insert(identity) {
                return Ok(
                    json!({"safe":false,"reason":"duplicate_event","previous":prior,
                    "message":"候选采集器重复返回同一事件，可能同时提供了旧版与新版标识。保留原绑定。"}),
                );
            }
        }
        let result = call("telemetry.compare", page.batch.clone())?;
        let stamp = result["snapshot"].as_str().context("no comparison stamp")?;
        if let Some(before) = &revision {
            ensure!(stamp == before, "ledger changed during review");
        } else {
            revision = Some(stamp.to_owned());
        }
        for (name, amount) in totals.as_object_mut().expect("fixed counter set") {
            *amount = json!(
                amount
                    .as_u64()
                    .and_then(|v| v.checked_add(result[name].as_u64()?))
                    .context("invalid comparison result")?
            );
        }
        digest.update(serde_json::to_vec(&page.batch)?);
        deferred = deferred.max(page.deferred);
        gap |= page
            .coverage
            .as_ref()
            .is_some_and(|c| matches!(c.state.as_str(), "partial" | "unavailable"));
        cursor = page.cursor;
        if !page.more {
            full = true;
            break;
        }
    }
    let generation = checked.context("missing scanner generation")?;
    let compatible = prior.as_ref() == Some(&generation);
    // Missing, deferred or renumbered events can reappear on a later page
    // with new billable IDs. Check *all* native session history, even when
    // this generation reports an empty or shifted time interval.
    let complete = full && deferred == 0 && !gap;
    let mut missing = 0;
    if full {
        let reverse = call("telemetry.compare", json!({"coverage":[0,i64::MAX]}))?;
        ensure!(
            reverse["snapshot"].as_str() == revision.as_deref(),
            "ledger changed during review"
        );
        let native = reverse["native"]
            .as_u64()
            .context("missing coverage count")?;
        let matches = totals["native_matches"]
            .as_u64()
            .context("missing matched count")?;
        missing = native
            .checked_sub(matches)
            .context("inconsistent native event count")?;
    }
    totals["missing_history"] = json!(missing);
    let safe = complete && totals["conflicts"] == 0 && missing == 0;
    Ok(json!({"safe":safe,"previous":prior,"candidate":generation,
        "resume":compatible,"records":seen.len(),"comparison":totals,"deferred":deferred,
        "complete":complete,"page_limit":MAX_PAGES,"snapshot":revision,"digest":format!("{:x}",digest.finalize()),
        "message":if !full { "预演超出单次核对上限，保留原绑定。" }
            else if !complete { "候选采集器仍有延后或缺失的来源，请补齐后重新预演。保留原绑定。" }
            else if missing>0 && !safe && totals["conflicts"]==0 { "候选采集器未覆盖原有事件，可能已改变记录 ID。保留原绑定。" }
            else if !safe { "发现同一事件的计量冲突，保留原绑定。" }
            else if compatible { "可接续原进度。历史金额及已入账归属保持不变。" }
            else { "使用独立扫描进度。重复事件保留原修订、历史金额和已入账归属。" }}))
}
