//! The selector may see one remaining percentage for an exact, recent
//! balance binding. Neither status nor dispatch calls a refresh capability.
use super::{Host, Route};
use agentdrome_metrics::{Metric, TargetRef};
use serde_json::{Value, json};

const FRESH_SECONDS: i64 = 300;

#[derive(Clone, Copy)]
pub(super) struct Balance {
    pub percent: f64,
    pub at: i64,
}

fn remaining(metrics: &[Metric], now: i64) -> Option<f64> {
    if metrics.is_empty()
        || metrics
            .iter()
            .any(|m| !m.key.starts_with("balance.") || m.reset_at.is_some_and(|reset| reset <= now))
    {
        return None;
    }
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

#[derive(Default)]
pub(super) struct Catalog(Option<Value>);

impl Catalog {
    pub fn balance(
        &mut self,
        ctx: &mut impl Host,
        route: &Route,
        node: &str,
        now: i64,
    ) -> Option<Balance> {
        let deps = ctx.resolutions()?;
        deps.get("telemetry.quota_status")?;
        deps.get("quota.targets")?;
        let id = format!("provider:{}", route.provider_id);
        let summary = ctx
            .call(
                "telemetry.quota_status",
                json!({"app":route.app,"node":node,"target_id":id,"limit":1}),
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
            || !(0..=now).contains(&at)
            || now - at > FRESH_SECONDS
            || target.id != id
            || target.provider_ref.as_deref() != Some(route.provider_id.as_str())
            || target.account_ref.as_deref() != Some(route.account_id.as_str())
        {
            return None;
        }
        let metrics: Vec<Metric> = serde_json::from_value(item["metrics"].clone()).ok()?;
        let percent = remaining(&metrics, now)?;
        // Avoid even listing other targets when the ledger has no usable
        // balance. Fetch the directory at most once for all eligible routes.
        let directory = self
            .0
            .get_or_insert_with(|| ctx.call("quota.targets", json!({})).unwrap_or_default());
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
            || [
                "revision",
                "account_ref",
                "provider_ref",
                "pool_ref",
                "plan",
            ]
            .iter()
            .any(|k| entry[*k] != item["target_v2"][*k])
        {
            return None;
        }
        Some(Balance { percent, at })
    }
}
