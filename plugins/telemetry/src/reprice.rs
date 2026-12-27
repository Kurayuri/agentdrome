//! Price one visible history page. Confirmation re-runs the same query and
//! quote against a single database generation, then applies only new estimates.
use crate::{
    ledger::{self, Entry, Metric},
    query,
};
use agentdrome_metrics::{CostKind, Usage};
use agentdrome_plugin_sdk::{Call, Capability, Effect, Phase, Visibility};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn capability() -> Capability {
    Capability::new("telemetry.reprice","预览并补齐历史费用",Effect::Write)
        .resource("ledger").visibility(Visibility::Local)
        .description("对本账本的单页历史明细试算，按时间从新到旧。只补未定价且已测量的明细，保留已有金额和日汇总。会话与网关需分开处理。")
        .input(query::schema("history"))
        .output(json!({"type":"object","required":["receipt","eligible","repriced","estimated_usd","skipped","unknown","changes","has_more"]}))
}

struct Candidate {
    entry: Entry,
    original: String,
}

impl Candidate {
    // Keep the original rank and bytes for a guarded, price-only write.
    fn read(db: &Connection, row: &Value) -> Result<Self> {
        let node = row["node"].as_str().context("missing history node")?;
        let app = row["app"].as_str().context("missing history application")?;
        let id = row["id"].as_str().context("missing history event")?;
        let stored = ledger::stored_id(db, node, app, id)?;
        let id = stored.as_str();
        let original: String = db
            .prepare_cached(
                "SELECT body FROM entries WHERE node=?1 AND kind='usage' AND app=?2 AND id=?3",
            )?
            .query_row(params![node, app, id], |r| r.get(0))?;
        let entry: Entry = serde_json::from_str(&original)?;
        entry.validate()?;
        ensure!(
            entry.key() == (node, "usage", app, id),
            "history key changed"
        );
        Ok(Self { entry, original })
    }

    fn save(&self, db: &Connection) -> Result<()> {
        let (node, _, app, id) = self.entry.key();
        let rows=db.prepare_cached(
            "UPDATE entries SET body=?1 WHERE node=?2 AND kind='usage' AND app=?3 AND id=?4 AND body=?5"
        )?.execute(params![serde_json::to_string(&self.entry)?,node,app,id,self.original])?;
        ensure!(rows == 1, "history changed during repricing");
        Ok(())
    }
}

pub fn run(
    db: &Connection,
    call: &Call,
    quote: impl FnOnce(Value) -> Result<Value>,
) -> Result<Value> {
    ensure!(
        matches!(call.phase, Phase::Preview | Phase::Apply),
        "expected preview or apply"
    );
    let mut input = call.input.clone();
    if !call.app.is_empty() {
        ensure!(
            input["app"].is_null() || input["app"] == call.app,
            "application mismatch"
        );
        input["app"] = json!(call.app);
    }

    // Use the same scope and ordering as history. Priced rows stay on their
    // original pages, so accepting page N cannot skip records on page N+1.
    let stamp = ledger::stamp(db)?;
    let filter = serde_json::from_value(input.clone())?;
    let history = query::history(db, &filter, false)?;
    let records = history["records"]
        .as_array()
        .context("invalid history page")?;
    let mut candidates = vec![];
    let mut requests = vec![];
    let mut skipped = json!({"day":0,"priced":0,"unmeasured":0});
    for row in records {
        let candidate = Candidate::read(db, row)?;
        let Metric::Usage(usage) = &candidate.entry.metric else {
            anyhow::bail!("not a usage detail")
        };
        let reason = if usage.end.is_some() {
            "day"
        } else if usage.cost_kind != CostKind::Unknown {
            "priced"
        } else if !usage.tokens_known() {
            "unmeasured"
        } else {
            requests.push(usage.clone());
            candidates.push(candidate);
            continue;
        };
        skipped[reason] = json!(skipped[reason].as_u64().unwrap_or_default() + 1);
    }

    let prices: Vec<Usage> = if requests.is_empty() {
        vec![]
    } else {
        let mut response = quote(json!({"records":requests}))?;
        serde_json::from_value(response["records"].take())?
    };
    ensure!(
        prices.len() == candidates.len(),
        "incomplete price response"
    );
    let receipt = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(&input, &stamp, &history, &prices))?)
    );
    let mut totals = query::Total::default();
    let mut changes = vec![];
    let mut updates = vec![];
    let mut unknown_reasons = BTreeMap::<String, usize>::new();
    for (mut candidate, price) in candidates.into_iter().zip(prices) {
        let Metric::Usage(usage) = &mut candidate.entry.metric else {
            anyhow::bail!("not a usage detail")
        };
        usage.accept_quote(price)?;
        if usage.cost_kind == CostKind::Unknown {
            let code = usage
                .quote
                .as_ref()
                .and_then(|q| q.reason.as_deref())
                .unwrap_or("unpriced");
            *unknown_reasons.entry(code.to_owned()).or_default() += 1;
            continue;
        }
        ensure!(
            usage.quote.is_some() && usage.cost_kind == CostKind::Estimate,
            "historical pricing requires an itemized estimate"
        );
        totals.add(usage)?;
        changes.push(
            json!({"node":candidate.entry.node, "app":usage.app, "id":ledger::public_id(&usage.id),
            "at":usage.at, "model":usage.model, "cost_usd":usage.cost_usd, "quote_v2":usage.quote}),
        );
        updates.push(candidate);
    }
    let more = history["has_more"] == true;
    let offset = input["offset"].as_u64().unwrap_or(0);
    let next = offset
        .checked_add(records.len() as u64)
        .context("invalid history offset")?;
    let report = json!({"receipt":receipt,"scanned":records.len(),"eligible":requests.len(),
        "repriced":updates.len(),"estimated_usd":totals.value()["estimated_usd"],
        "unknown":requests.len()-updates.len(),"unknown_reasons":unknown_reasons,"skipped":skipped,
        "changes":changes,"has_more":more,"next_offset":more.then_some(next),
        "message":"仅在当前账本补齐本页列出的估算费用，不修改其他节点上的副本。"});
    if call.phase == Phase::Apply {
        ensure!(
            call.preview.as_ref() == Some(&report),
            "history or quote changed, preview again"
        );
        for candidate in &updates {
            candidate.save(db)?;
        }
        if !updates.is_empty() {
            ledger::bump(db)?;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
