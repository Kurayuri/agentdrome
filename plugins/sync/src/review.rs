//! Review one bounded slice against a draft binding. Scanner and review caches
//! are disposable. Only confirmation starts an independent validation run.
mod cache;
use crate::{
    collect::{self, Invoke},
    queue::{Checkpoint, Queue},
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{Duration, Instant},
};

// Reserve headroom below both host limits (256 dependencies and 90 seconds).
const PAGES: usize = 32;
const BUDGET: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize)]
struct Progress {
    checked: Option<Checkpoint>,
    records: u64,
    cursor: Option<String>,
    totals: Value,
    deferred: u64,
    gap: bool,
    digest: String,
    inventory: Option<String>,
    price: Option<String>,
}

fn hash(value: impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)))
}

// Legacy implementations omit the stamp or report null. Store only a digest
// of each optional stamp, never plugin-provided metadata in the review cache.
fn stamp(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let text = value.as_str().context("invalid review stamp")?;
    ensure!(
        !text.is_empty() && text.len() <= 256 && !text.contains(char::is_control),
        "invalid review stamp"
    );
    hash(text).map(Some)
}

impl Progress {
    fn new() -> Self {
        Self {
            checked: None,
            records: 0,
            cursor: None,
            totals: json!({"native_matches":0,"new":0,"unchanged":0,"conflicts":0,"higher_revisions":0,"price_differences":0}),
            deferred: 0,
            gap: false,
            digest: String::new(),
            inventory: None,
            price: None,
        }
    }

    fn advance(
        &mut self,
        queue: &Queue,
        db: &rusqlite::Connection,
        slot: &str,
        ledger: &Value,
        call: &mut Invoke<'_>,
    ) -> Result<Value> {
        let started = Instant::now();
        for _ in 0..PAGES {
            let mut inventory = None;
            let mut price = None;
            let page = collect::scan(queue, self.cursor.as_deref(), &mut |op, input| {
                let result = call(op, input)?;
                match op {
                    "usage.collect" => inventory = stamp(&result["journal_snapshot"])?,
                    "pricing.quote" => price = stamp(&result["rate_version"])?,
                    _ => {}
                }
                Ok(result)
            })?;
            let rows = page.batch["records"]
                .as_array()
                .context("invalid records")?;
            let generation = page.checkpoint.context("missing scanner generation")?;
            if let Some(checked) = &self.checked {
                if checked != &generation
                    || self.inventory != inventory
                    || (self.records > 0 && !rows.is_empty() && price != self.price)
                {
                    return Ok(restart("scanner_or_price_changed"));
                }
            } else {
                self.checked = Some(generation);
                self.inventory = inventory;
            }
            if self.price.is_none() {
                self.price = price;
            }
            if !cache::unique(db, slot, rows)? {
                return Ok(json!({"safe":false,"reason":"duplicate_event",
                    "message":"候选采集器重复返回同一事件，可能同时提供了旧版与新版标识。保留原绑定。"}));
            }
            let result = call("telemetry.compare", page.batch.clone())?;
            if result["snapshot"] != ledger["snapshot"] {
                return Ok(restart("ledger_changed"));
            }
            for (name, amount) in self.totals.as_object_mut().expect("fixed counters") {
                *amount = json!(
                    amount
                        .as_u64()
                        .and_then(|v| v.checked_add(result[name].as_u64()?))
                        .context("invalid comparison result")?
                );
            }
            self.digest = hash((
                &self.digest,
                &page.batch,
                &self.inventory,
                &self.price,
                &page.cursor,
            ))?;
            self.records = self
                .records
                .checked_add(rows.len() as u64)
                .context("excessive review length")?;
            self.deferred = self.deferred.max(page.deferred);
            self.gap |= page
                .coverage
                .as_ref()
                .is_some_and(|c| matches!(c.state.as_str(), "partial" | "unavailable"));
            self.cursor = page.cursor;
            if !page.more {
                return self.complete(ledger);
            }
            if started.elapsed() >= BUDGET {
                break;
            }
        }
        Ok(
            json!({"safe":false,"continuable":true,"complete":false,"records":self.records,
            "digest":self.digest,"deferred":self.deferred,"comparison":self.totals,
            "message":"本轮已核对部分历史。再次预演可继续核对，完成前保留原绑定。"}),
        )
    }

    fn complete(&self, ledger: &Value) -> Result<Value> {
        // A candidate can shift timestamps or restart numbering. Check every
        // original native event, including those outside its reported range.
        let native = ledger["native"]
            .as_u64()
            .context("missing coverage count")?;
        let matches = self.totals["native_matches"]
            .as_u64()
            .context("missing matched count")?;
        let missing = native
            .checked_sub(matches)
            .context("inconsistent native event count")?;
        let mut totals = self.totals.clone();
        totals["missing_history"] = json!(missing);
        let complete = self.deferred == 0 && !self.gap;
        let safe = complete && totals["conflicts"] == 0 && missing == 0;
        Ok(
            json!({"safe":safe,"complete":complete,"records":self.records,"comparison":totals,
            "deferred":self.deferred,"digest":self.digest,
            "message":if !complete {"候选采集器仍有延后或缺失的来源，请补齐后重新预演。保留原绑定。"}
                else if missing>0 && totals["conflicts"]==0 {"候选采集器未覆盖原有事件，可能已改变记录 ID。保留原绑定。"}
                else if !safe {"发现同一事件的计量冲突，保留原绑定。"}
                else {"使用独立扫描进度。重复事件保留原修订、历史金额和已入账归属。"}}),
        )
    }
}

fn restart(reason: &str) -> Value {
    json!({"safe":false,"reason":reason,"message":"核对期间数据源、价目表或账本发生变化，请重新预演。保留原绑定。"})
}

pub fn review(dir: &Path, queue: &Queue, req: &Call, call: &mut Invoke<'_>) -> Result<Value> {
    let collector = queue
        .collector
        .as_ref()
        .context("candidate is not routable")?;
    ensure!(
        req.input["candidate"] == collector.id,
        "check the effective collector binding"
    );
    let prior = queue.checkpoint()?;
    if queue.state("usage")?.1.is_some() {
        return Ok(
            json!({"safe":false,"reason":"staged_batch","previous":prior,
            "message":"先在原绑定下完成暂存批次的入账，再切换采集器。"}),
        );
    }
    let ledger = call("telemetry.compare", json!({"coverage":[0,i64::MAX]}))?;
    ensure!(stamp(&ledger["snapshot"])?.is_some(), "no comparison stamp");
    let validation = req.input["validation"].as_str();
    let after = req.input["after"].as_str();
    let context = hash((
        &req.node, &queue.app, &prior, collector, &ledger, validation,
    ))?;
    let mut cache = cache::Cache::open(dir, &queue.app, validation.is_some())?;
    cache.step(&context, after, |db, slot, state| {
        let mut review = state.advance(queue, db, slot, &ledger, call)?;
        let compatible = prior.is_some() && state.checked == prior;
        review["previous"] = json!(prior);
        review["candidate"] = json!(state.checked);
        review["resume"] = json!(compatible);
        review["snapshot"] = ledger["snapshot"].clone();
        review["page_limit"] = json!(PAGES);
        if compatible && review["safe"] == true {
            review["message"] = json!("可接续原进度。历史金额及已入账归属保持不变。");
        }
        Ok(review)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_are_optional_bounded_and_stored_as_digests() {
        assert_eq!(stamp(&Value::Null).unwrap(), None);
        let digest = stamp(&json!("source-marker")).unwrap().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains("source-marker"));
        assert_ne!(Some(digest), stamp(&json!("new-source-marker")).unwrap());
        for invalid in [json!(""), json!("x".repeat(257)), json!({}), json!("a\nb")] {
            assert!(stamp(&invalid).is_err());
        }
    }
}
