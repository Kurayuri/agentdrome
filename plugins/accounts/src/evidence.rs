//! A recommendation consumes an existing local observation only when the
//! current managed target still proves the same login and binding.
use super::{Candidate, Policy};
use agentdrome_metrics::{Metric, TargetRef};
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Deserialize)]
struct Sample {
    app: String,
    node: String,
    target_v2: TargetRef,
    at: i64,
    status: String,
    last_success_at: Option<i64>,
    metrics: Vec<Metric>,
}

struct Binding {
    target: TargetRef,
    verified: bool,
}

#[derive(Default)]
pub(super) struct Evidence {
    targets: BTreeMap<Uuid, Vec<Binding>>,
    samples: BTreeMap<String, Sample>,
}

impl Evidence {
    pub fn read(ctx: &mut Context, call: &Call) -> Result<Self> {
        let mut proof = Self::default();
        let mut done = false;
        let mut offset = 0;
        for _ in 0..8 {
            let mut reply = ctx.call(
                "telemetry.quota_status",
                json!({
                    "app":call.app,"node":call.local_node,"offset":offset,"limit":500
                }),
            )?;
            let items: Vec<Sample> = serde_json::from_value(reply["items"].take())?;
            offset += items.len();
            for item in items {
                item.target_v2.validate()?;
                ensure!(
                    item.node == call.local_node
                        && item.app == call.app
                        && proof
                            .samples
                            .insert(item.target_v2.id.clone(), item)
                            .is_none(),
                    "本机配额历史不一致"
                );
            }
            if reply["has_more"] == false {
                done = true;
                break;
            }
        }
        ensure!(done, "配额历史不完整");
        let directory = ctx.call("quota.targets", json!({}))?;
        let entries = directory["targets"].as_array().context("未找到目标目录")?;
        let mut seen = BTreeSet::new();
        for entry in entries {
            if entry["kind"] != "native"
                || entry["account_ref"].is_null()
                || entry["custody"] != "local"
            {
                continue;
            }
            let account: Uuid = serde_json::from_value(entry["account_ref"].clone())?;
            let target: TargetRef = serde_json::from_value(json!({
                "id": entry["id"],"revision":entry["revision"],"account_ref":entry["account_ref"],
                "provider_ref":entry["provider_ref"],"pool_ref":entry["pool_ref"],"plan":entry["plan"]
            }))?;
            target.validate()?;
            ensure!(
                entry["node"] == call.local_node
                    && entry["app"] == call.app
                    && seen.insert(target.id.clone()),
                "本机配额目标不一致"
            );
            let verified = entry["login_status"] == "authenticated"
                && entry["status"] == "ready"
                && entry["available"] == true
                && target.pool_ref.is_some();
            proof
                .targets
                .entry(account)
                .or_default()
                .push(Binding { target, verified });
        }
        Ok(proof)
    }

    pub fn check(&self, row: &mut Candidate, policy: Policy, min: f64, age: i64, now: i64) {
        row.status = self.status(row, policy, min, age, now).into();
        row.eligible = row.status == "ready";
    }

    fn status(
        &self,
        row: &mut Candidate,
        policy: Policy,
        min: f64,
        age: i64,
        now: i64,
    ) -> &'static str {
        let Some(targets) = self.targets.get(&row.account_id) else {
            return "binding_missing";
        };
        let Some(first) = targets.first() else {
            return "binding_missing";
        };
        // Several provider aliases may refer to one native login. Demand a
        // single pool proof for that account, then use the latest observation
        // across its aliases. A tied failure always wins.
        if targets
            .iter()
            .any(|b| !b.verified || b.target.pool_ref != first.target.pool_ref)
        {
            return "unverified";
        }
        row.verified = true;
        let mut recent = None;
        let mut changed = false;
        for binding in targets {
            let Some(sample) = self.samples.get(&binding.target.id) else {
                continue;
            };
            if sample.target_v2 != binding.target {
                changed = true;
                continue;
            }
            if recent.is_none_or(|old: &Sample| {
                (sample.at, sample.status != "ok") > (old.at, old.status != "ok")
            }) {
                recent = Some(sample);
            }
        }
        let Some(sample) = recent else {
            return if changed {
                "binding_changed"
            } else {
                "unmeasured"
            };
        };
        row.last_success_at = sample.last_success_at;
        if sample.status != "ok" {
            return "last_query_failed";
        }
        if sample.at > now
            || sample.at < now - age
            || sample.last_success_at != Some(sample.at)
            || sample
                .metrics
                .iter()
                .any(|m| m.reset_at.is_some_and(|at| at <= now))
        {
            return "stale";
        }
        let Some(remaining) = remaining(&sample.metrics) else {
            return "unmeasured";
        };
        row.remaining_percent = Some(remaining);
        if remaining == 0. {
            return "exhausted";
        }
        if policy == Policy::Threshold && remaining < min {
            return "below_threshold";
        }
        "ready"
    }
}

fn remaining(metrics: &[Metric]) -> Option<f64> {
    let mut least = None::<f64>;
    for m in metrics {
        let percent = match (m.percent, m.remaining, m.total) {
            (Some(used), _, _) => 100. - used,
            (_, Some(left), Some(total)) if total > 0. => 100. * left / total,
            _ => return None,
        };
        if !(0.0..=100.0).contains(&percent) {
            return None;
        }
        least = Some(least.map_or(percent, |v| v.min(percent)));
    }
    least
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Sample {
        serde_json::from_value(json!({"app":"codex","node":"local","at":1000,"last_success_at":1000,
            "status":"ok","target_v2":{"id":"one","account_ref":Uuid::nil(),"revision":"1","pool_ref":"verified"},
            "metrics":[{"key":"5h","label":"5h","percent":40},{"key":"week","label":"week","percent":95}]})).unwrap()
    }

    #[test]
    fn minimum_window_and_proof_both_matter() {
        let mut proof = Evidence::default();
        proof.targets.insert(
            Uuid::nil(),
            vec![Binding {
                target: sample().target_v2,
                verified: true,
            }],
        );
        let mut row = Candidate::default();
        let mut status = |s: Sample, policy: Policy| {
            proof.samples.insert("one".into(), s);
            proof.status(&mut row, policy, 10., 60, 1050)
        };
        assert_eq!(status(sample(), Policy::Threshold), "below_threshold");
        assert_eq!(status(sample(), Policy::Health), "ready");
        let mut s = sample();
        s.target_v2.revision = "2".into();
        assert_eq!(status(s, Policy::Health), "binding_changed");
        let mut s = sample();
        s.target_v2.pool_ref = Some("other".into());
        assert_eq!(status(s, Policy::Health), "binding_changed");
        let mut s = sample();
        s.status = "timeout".into();
        assert_eq!(status(s, Policy::Health), "last_query_failed");
        let mut s = sample();
        s.metrics[0].reset_at = Some(1049);
        assert_eq!(status(s, Policy::Health), "stale");
        let mut s = sample();
        s.at = 900;
        s.last_success_at = Some(900);
        assert_eq!(status(s, Policy::Threshold), "stale");
    }
}
