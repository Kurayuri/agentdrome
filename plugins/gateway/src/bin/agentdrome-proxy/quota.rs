//! The selector may see one remaining percentage for an exact, recent
//! balance binding. Neither status nor dispatch calls a refresh capability.
use super::{Host, Route};
use agentdrome_metrics::{Metric, TargetRef};
use serde_json::{Value, json};
use std::collections::HashMap;

const FRESH_SECONDS: i64 = 300;

#[derive(Clone, Copy)]
pub(super) struct Balance {
    pub percent: f64,
    pub at: i64,
}

// A new positive absolute reading (no total) can supersede an exhausted
// observation even though it cannot supply a percentage for ranking.
struct Reading {
    target: TargetRef,
    at: i64,
    percent: Option<f64>,
}

fn remaining(metrics: &[Metric]) -> Option<f64> {
    // Never combine unlike currencies. Without a positive total, the
    // absolute amount proves exhaustion only if every balance is depleted.
    if metrics.iter().all(|m| m.remaining.is_some_and(|n| n <= 0.)) {
        return Some(0.);
    }
    let [m] = metrics else { return None };
    let percent = match (m.remaining, m.total) {
        (Some(n), Some(total)) if total > 0. => n / total * 100.,
        _ => 100. - m.percent?,
    };
    (percent.is_finite() && (0.0..=100.).contains(&percent)).then_some(percent)
}

fn read(ctx: &mut impl Host, route: &Route, node: &str, now: i64) -> Option<Reading> {
    let id = format!("provider:{}", route.provider_id);
    // quota_status groups before paging. Bound the scan, but do not hide
    // future clock skew by selecting an older observation instead.
    let from = now.saturating_sub(FRESH_SECONDS).max(0);
    let summary = ctx
        .call(
            "telemetry.quota_status",
            json!({"app":route.app,"node":node,"target_id":id,"from":from,"limit":1}),
        )
        .ok()?;
    let [item] = summary["items"].as_array()?.as_slice() else {
        return None;
    };
    let at = item["at"].as_i64()?;
    let target: TargetRef = serde_json::from_value(item["target_v2"].clone()).ok()?;
    target.validate().ok()?;
    if item["status"] != "ok"
        || item["app"] != route.app
        || item["node"] != node
        || item["provider"] != route.provider_id
        || item["last_success_at"] != at
        || !(from..=now).contains(&at)
        || target.id != id
        || target.provider_ref.as_deref() != Some(route.provider_id.as_str())
        || target.account_ref.as_deref() != Some(route.account_id.as_str())
    {
        return None;
    }
    let metrics: Vec<Metric> = serde_json::from_value(item["metrics"].clone()).ok()?;
    if metrics.is_empty()
        || metrics
            .iter()
            .any(|m| !m.key.starts_with("balance.") || m.reset_at.is_some_and(|reset| reset <= now))
    {
        return None;
    }
    Some(Reading {
        target,
        at,
        percent: remaining(&metrics),
    })
}

fn binding(directory: &Value, route: &Route, node: &str) -> Option<TargetRef> {
    let id = format!("provider:{}", route.provider_id);
    let mut matches = directory["targets"]
        .as_array()?
        .iter()
        .filter(|t| t["id"] == id);
    let entry = matches.next()?;
    if matches.next().is_some()
        || entry["node"] != node
        || entry["app"] != route.app
        || entry["kind"] != "balance"
        || entry["capability"] != "quota.balance"
        || entry["custody"] != "local"
        || entry["status"] != "ready"
        || entry["available"] != true
        || entry["provider_ref"] != route.provider_id
        || entry["account_ref"] != route.account_id
    {
        return None;
    }
    let target: TargetRef = serde_json::from_value(json!({
        "id": id, "revision": entry["revision"], "account_ref": entry["account_ref"],
        "provider_ref": entry["provider_ref"], "pool_ref": entry["pool_ref"], "plan": entry["plan"]
    }))
    .ok()?;
    target.validate().ok()?;
    Some(target)
}

// Only the caller's authorized intersection is passed here. Validate each
// observation against that target's own current revision before pooling it.
pub(super) fn balances<'a>(
    ctx: &mut impl Host,
    routes: impl Iterator<Item = &'a Route>,
    node: &str,
    now: i64,
) -> HashMap<&'a str, Balance> {
    let mut result = HashMap::new();
    if !ctx.resolutions().is_some_and(|deps| {
        deps.get("telemetry.quota_status").is_some() && deps.get("quota.targets").is_some()
    }) {
        return result;
    }
    let routes: Vec<_> = routes.collect();
    let mut readings: Vec<_> = routes
        .iter()
        .filter_map(|r| read(ctx, r, node, now))
        .collect();
    if readings.is_empty() {
        return result;
    }
    let Ok(directory) = ctx.call("quota.targets", json!({})) else {
        return result;
    };
    let bindings: Vec<_> = routes
        .into_iter()
        .filter_map(|r| Some((r, binding(&directory, r, node)?)))
        .collect();
    readings.retain(|q| bindings.iter().any(|(_, t)| *t == q.target));
    for (route, target) in bindings {
        // At most eight candidates in one app on one node. A shared account
        // alone never proves a shared balance. Ties use the lower percentage.
        let latest = readings
            .iter()
            .filter(|q| {
                q.target == target
                    || target.pool_ref.is_some()
                        && target.pool_ref == q.target.pool_ref
                        && target.account_ref == q.target.account_ref
            })
            .max_by(|a, b| {
                a.at.cmp(&b.at).then_with(|| {
                    b.percent
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&a.percent.unwrap_or(f64::INFINITY))
                })
            });
        if let Some(q) = latest
            && let Some(percent) = q.percent
        {
            result.insert(route.provider_id.as_str(), Balance { percent, at: q.at });
        }
    }
    result
}
