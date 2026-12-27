//! Per-target notification permission exposes opaque conditions, never a
//! ledger, account directory or an invocation. No report triggers collection.
use super::{contract::*, invalid};
use agentdrome_contracts::{Invoke, Outcome, now};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub struct Notifications;
static ACTIONS: &[Action] = &[Action::new(
    "notifications.status",
    "读取提醒状态",
    "notifications.read",
    Risk::Read,
)];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    threshold: u8,
    quota: bool,
    collection: bool,
}

fn key(value: Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn remaining(metric: &Value, at: i64) -> Option<f64> {
    if !metric["reset_at"].is_null() && metric["reset_at"].as_i64()? <= at {
        return None;
    }
    let amount = if let Some(used) = metric["percent"].as_f64() {
        100.0 - used
    } else {
        let total = metric["total"].as_f64().filter(|t| *t > 0.)?;
        let left = metric["remaining"]
            .as_f64()
            .or_else(|| Some(total - metric["used"].as_f64()?))?;
        100.0 * left / total
    };
    (0.0..=100.0).contains(&amount).then_some(amount)
}

type Conditions = BTreeMap<String, Option<bool>>;
#[derive(Default)]
struct Observations {
    pools: BTreeMap<String, (i64, bool, Option<bool>)>,
    expired: Conditions,
}

impl Observations {
    fn update(&mut self, row: &Value, node: &str, threshold: u8, at: i64) -> Option<()> {
        let target = &row["target_v2"];
        let app = row["app"].as_str()?;
        let id = target["id"].as_str()?;
        let revision = target["revision"].as_str()?;
        let time = row["at"].as_i64()?;
        let fresh = (at - 3600..=at).contains(&time);
        let last = row["last_success_at"].as_i64().unwrap_or(i64::MIN);
        let ok = fresh && row["status"] == "ok" && last == time;
        let condition = if fresh && row["status"] == "auth_expired" {
            Some(true)
        } else {
            ok.then_some(false)
        };
        let identity = key(json!([node, app, "target", id, revision]));
        if row["node"] != node || self.expired.insert(identity.clone(), condition).is_some() {
            return None;
        }
        let pool = target["pool_ref"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or(identity, |p| key(json!([node, app, "pool", p])));
        if self.pools.get(&pool).is_none_or(|(previous, valid, _)| {
            last > *previous || last == *previous && ok && !valid
        }) {
            let low = if ok {
                let values: Vec<_> = row["metrics"]
                    .as_array()?
                    .iter()
                    .map(|m| remaining(m, at))
                    .collect();
                if values.iter().flatten().any(|v| *v <= f64::from(threshold)) {
                    Some(true)
                } else {
                    (!values.is_empty() && values.iter().all(Option::is_some)).then_some(false)
                }
            } else {
                None
            };
            self.pools.insert(pool, (last, ok, low));
        }
        Some(())
    }

    fn output(self) -> Value {
        let low: Conditions = self
            .pools
            .into_iter()
            .map(|(key, (_, _, low))| (key, low))
            .collect();
        json!({"low":low,"expired":self.expired})
    }
}

async fn quota(ctx: &Context<'_>, threshold: u8) -> Option<Value> {
    let core = &ctx.app.core;
    let node = &core.node.id;
    let generation = core.generation().await;
    let mut rows = Observations::default();
    let mut total = None;
    let at = now();
    for _ in 0..16 {
        ctx.check().ok()?;
        let req = Invoke::new(
            "telemetry.quota_status",
            json!({"node":node,"offset":rows.expired.len(),"limit":250}),
        );
        let page = core
            .builtin_query(&req, "telemetry", generation)
            .await
            .ok()?;
        let items = page["items"].as_array()?;
        if total.is_some() && total != page["total"].as_u64() {
            return None;
        }
        total = page["total"].as_u64();
        for row in items {
            rows.update(row, node, threshold, at)?;
        }
        if !page["has_more"].as_bool()? {
            return total
                .is_none_or(|n| n == rows.expired.len() as u64)
                .then(|| rows.output());
        }
        if items.is_empty() {
            return None;
        }
    }
    None
}

#[async_trait]
impl Module for Notifications {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }
    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let filter: Filter = decode(input)?;
        if !(1..=100).contains(&filter.threshold) {
            return Err(invalid());
        }
        let mut result = json!({});
        if filter.quota {
            result["quota"] = quota(ctx, filter.threshold).await.unwrap_or(Value::Null);
        }
        if filter.collection {
            let summary = ctx
                .app
                .management
                .console()?
                .controls
                .collection(ctx.app.core.store())?;
            let mut checks = Conditions::new();
            for row in summary["jobs"]["latest"].as_array().ok_or_else(invalid)? {
                let state = match row["status"].as_str() {
                    Some("failed" | "partial") => Some(true),
                    Some("ok") => Some(false),
                    _ => None,
                };
                checks.insert(
                    key(json!([row["app"], row["lane"], row["last_success"]])),
                    state,
                );
            }
            result["jobs"] = json!(checks);
        }
        ctx.check()?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alert_status_hides_targets_and_handles_unknown_expired_and_shared_windows() {
        let mut values = Observations::default();
        let mut row = json!({"node":"n","app":"codex","at":4001,"last_success_at":4001,
            "status":"ok","target_v2":{"id":"unpublished","revision":"secret","pool_ref":"shared"},
            "metrics":[{"percent":99,"reset_at":5000}]});
        values.update(&row, "n", 10, 4100).unwrap();
        row["target_v2"]["id"] = json!("another");
        row["status"] = json!("auth_expired");
        values.update(&row, "n", 10, 4100).unwrap();
        row["target_v2"] = json!({"id":"third","revision":"secret"});
        row["status"] = json!("ok");
        row["metrics"][0]["reset_at"] = json!(4100);
        values.update(&row, "n", 10, 4100).unwrap();
        let report = values.output();
        assert!(!report.to_string().contains("secret"));
        assert_eq!(
            report["expired"]
                .as_object()
                .unwrap()
                .values()
                .filter(|v| **v == true)
                .count(),
            1
        );
        let low = report["low"].as_object().unwrap();
        assert_eq!(low.len(), 2);
        assert!(low.values().any(|v| *v == true));
        assert!(low.values().any(Value::is_null));
    }
}
