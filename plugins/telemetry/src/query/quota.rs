//! Latest per target and last successful observation for that exact binding.
//! Sample time, not replay/arrival order, decides freshness. V1 observations
//! lack an identity proof and stay in the separate history view.
use super::{Filter, filter::Channel};
use crate::ledger::Metric;
use agentdrome_metrics::{Observation, TargetRef};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct Latest {
    target: TargetRef,
    observation_id: String,
    provider: String,
    status: String,
    at: i64,
    success: Option<Box<Observation>>,
}

pub fn quota_status(db: &Connection, filter: &Filter) -> Result<Value> {
    let limit = filter.page_size()?;
    let mut scope = filter.clone();
    let status = scope.status.take();
    let mut latest = BTreeMap::new();
    scope.visit(
        db,
        Channel::Sessions,
        true,
        super::filter::Scan::Latest,
        |entry, _| {
            let Metric::Quota(q) = entry.metric else {
                return Ok(true);
            };
            let Some(target) = &q.target else {
                return Ok(true);
            };
            let row = latest
                .entry((entry.node, q.app.clone(), target.id.clone()))
                .or_insert_with(|| Latest {
                    target: target.clone(),
                    observation_id: q.id.clone(),
                    provider: q.provider.clone(),
                    status: q.status.clone(),
                    at: q.at,
                    success: None,
                });
            if row.success.is_none()
                && q.status == "ok"
                && !q.metrics.is_empty()
                && row.target.revision == target.revision
                && row.target.account_ref == target.account_ref
                && row.target.provider_ref == target.provider_ref
                && row.target.pool_ref == target.pool_ref
            {
                row.success = Some(q);
            }
            Ok(true)
        },
    )?;
    let mut rows: Vec<_> = latest
        .into_iter()
        .filter(|(_, v)| status.as_ref().is_none_or(|s| s == &v.status))
        .collect();
    // Match Filter::visit after regrouping by target. Within the same
    // node, app and second, the ID is only a deterministic tie-breaker.
    rows.sort_by(|((node, app, _), a), ((other_node, other_app, _), b)| {
        b.at.cmp(&a.at)
            .then_with(|| node.cmp(other_node))
            .then_with(|| app.cmp(other_app))
            .then_with(|| b.observation_id.cmp(&a.observation_id))
    });
    let mut pools = BTreeSet::new();
    let mut samples = BTreeMap::new();
    let mut items = vec![];
    let mut bytes = 0;
    for (i, ((node, app, id), row)) in rows.iter().enumerate() {
        // A pool proof is scoped to its issuing node and app. Without one,
        // identical account names and balances never suffice to merge targets.
        let key = (
            node,
            app,
            row.target.pool_ref.is_some(),
            row.target.pool_ref.as_ref().unwrap_or(id),
        );
        pools.insert(key);
        if let Some(q) = row.success.as_deref() {
            let best = samples.entry(key).or_insert(q);
            if (q.at, &q.id) > (best.at, &best.id) {
                *best = q;
            }
        }
        if i < filter.offset || items.len() >= limit || bytes >= 4 * 1024 * 1024 {
            continue;
        }
        let mut item = json!({"node":node,"app":app,"target_v2":row.target,
            "provider":row.provider,"at":row.at,"status":row.status,
            "last_success_at":row.success.as_ref().map(|q|q.at),
            "metrics":row.success.as_ref().map(|q|q.metrics.as_slice()).unwrap_or_default()});
        bytes += serde_json::to_vec(&item)?.len();
        if bytes > 4 * 1024 * 1024 && !items.is_empty() {
            continue;
        }
        if row.success.is_none() {
            item.as_object_mut().unwrap().remove("last_success_at");
        }
        items.push(item);
    }
    // Only additive absolute balances having identical windows and units.
    // Never add percentages, currencies or differently resetting windows.
    let mut totals = BTreeMap::new();
    for sample in samples.values() {
        for metric in &sample.metrics {
            if let (Some(unit), Some(amount)) = (&metric.unit, metric.remaining)
                && unit != "%"
                && unit != "percent"
            {
                let total = totals
                    .entry((&metric.key, unit, metric.reset_at))
                    .or_insert((0, 0f64));
                total.0 += 1;
                total.1 += amount;
            }
        }
    }
    let balances:Vec<_>=totals.into_iter().map(|((key,unit,reset_at),(count,remaining))|
        json!({"key":key,"unit":unit,"reset_at":reset_at,"pools":count,"remaining":remaining})).collect();
    Ok(
        json!({"items":items,"has_more":rows.len()>filter.offset.saturating_add(items.len()),
        "total":rows.len(),"pools":pools.len(),"measured_pools":samples.len(),"balances":balances}),
    )
}
