//! A simulation is deliberately separate from pricing.quote. Copies of
//! historical rows can be recalculated, but no amount is written back.
use crate::{Policy, catalog::Catalog, directory::Source, quote::Book};
use agentdrome_metrics::{CostKind, Usage, money};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    records: Vec<Value>,
    rates: Option<Catalog>,
    #[serde(default)]
    source: Source,
}

pub fn run(dir: &Path, policy: Policy, input: &Value) -> Result<Value> {
    let request: Request = serde_json::from_value(input.clone())?;
    ensure!(
        (1..=256).contains(&request.records.len()),
        "请提供 1 至 256 条用量样本"
    );
    let manual = request.rates.is_some();
    let book = Book::load_source(dir, policy, request.rates, request.source)?;
    let mut records = Vec::new();
    let mut differences = Vec::new();
    let mut skipped = 0;
    for mut raw in request.records {
        let fields = raw.as_object_mut().context("请使用用量明细对象")?;
        // Optional ledger display fields do not participate in quoting.
        let node = fields
            .remove("node")
            .map(serde_json::from_value::<String>)
            .transpose()?;
        let alias = fields
            .remove("account_alias")
            .map(serde_json::from_value::<String>)
            .transpose()?;
        let mut row: Usage = serde_json::from_value(raw)?;
        row.validate()?;
        if row.end.is_some() {
            skipped += 1;
        } else {
            let before = row.cost_usd.take();
            let kind = std::mem::take(&mut row.cost_kind);
            row.quote = None;
            book.quote(&mut row)?;
            let changed = before.as_deref().map(money).transpose()?
                != row.cost_usd.as_deref().map(money).transpose()?;
            if kind != CostKind::Unknown || changed {
                differences.push(
                    json!({"node":node,"id":row.id,"before":before,"before_kind":kind,
                    "after":row.cost_usd,"changed":changed}),
                );
            }
        }
        let mut output = serde_json::to_value(row)?;
        if let Some(node) = node {
            output["node"] = json!(node);
        }
        if let Some(alias) = alias {
            output["account_alias"] = json!(alias);
        }
        records.push(output);
    }
    Ok(json!({"records":records,"version":book.version,
        "selected":if manual{json!("manual")}else{json!(request.source)},
        "skipped_daily":skipped,"comparisons":differences,
        "message":"只试算明细副本，原金额、当前目录和账本保持不变。"}))
}
