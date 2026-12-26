mod filter;
mod quota;
mod reconcile;
use crate::ledger::Metric;
pub use agentdrome_metrics::Total;
use anyhow::Result;
pub use filter::{Filter, schema};
pub use quota::quota_status;
pub use reconcile::reconcile;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn summary(db: &Connection, filter: &Filter, group: bool) -> Result<Value> {
    let mut total = Total::default();
    let mut prompt_model_groups = 0u64;
    let mut groups = BTreeMap::<(String, String, String), Total>::new();
    let mut mapped = BTreeMap::<String, Total>::new();
    filter.visit(db, filter.channel, false, filter::Scan::All, |entry, _| {
        if let Metric::Usage(u) = &entry.metric {
            total.add(u)?;
            if group {
                if agentdrome_metrics::observed::prompt_model_group(&u.app, &u.source) {
                    prompt_model_groups += u.requests;
                }
                groups
                    .entry((entry.node.clone(), u.app.clone(), u.model.clone()))
                    .or_default()
                    .add(u)?;
                if let Some(alias) = filter.alias(&entry) {
                    mapped.entry(alias.to_owned()).or_default().add(u)?;
                }
            }
        }
        Ok(true)
    })?;
    let mut value = total.value();
    if !mapped.is_empty() {
        value["mapped_accounts"] = Value::Array(
            mapped
                .into_iter()
                .map(|(alias, total)| {
                    let mut row = total.value();
                    row["alias"] = alias.into();
                    row
                })
                .collect(),
        );
    }
    if group {
        // Diagnostics describe the original source while details remain.
        // Internal additive totals must still compare equal after compaction.
        if prompt_model_groups > 0 {
            value["prompt_model_groups"] = prompt_model_groups.into();
        }
        value["groups"] = Value::Array(
            groups
                .into_iter()
                .map(|((node, app, model), sum)| {
                    let mut item = sum.value();
                    item["node"] = node.into();
                    item["app"] = app.into();
                    item["model"] = model.into();
                    item
                })
                .collect(),
        );
    }
    Ok(value)
}

pub fn history(db: &Connection, filter: &Filter, quota: bool) -> Result<Value> {
    let limit = filter.page_size()?;
    let mut data = Vec::new();
    let mut size = 0;
    let mut more = false;
    filter.visit(
        db,
        filter.channel,
        quota,
        filter::Scan::Page,
        |entry, bytes| {
            size += bytes;
            if data.len() == limit || size > 4 * 1024 * 1024 {
                more = true;
                return Ok(false);
            }
            let alias = filter.alias(&entry);
            let mut item = match entry.metric {
                Metric::Usage(mut u) => {
                    u.id = crate::ledger::public_id(&u.id);
                    serde_json::to_value(u)?
                }
                Metric::Quota(q) => serde_json::to_value(q)?,
                Metric::Retired(_) => anyhow::bail!("unexpected retention marker"),
            };
            if let Some(alias) = alias {
                item["account_alias"] = json!(alias);
            }
            item["node"] = entry.node.into();
            data.push(item);
            Ok(true)
        },
    )?;
    let snapshot = crate::ledger::stamp(db)?;
    Ok(if quota {
        json!({"observations":data,"has_more":more,"snapshot":snapshot})
    } else {
        json!({"records":data,"has_more":more,"snapshot":snapshot})
    })
}
