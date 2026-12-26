//! User-approved refresh by exact target. This is independent of periodic
//! collection for the current login. Each target owns one durable outbox lane.
mod plan;

use crate::{
    collect,
    queue::{Prepared, Queue},
};
use agentdrome_metrics::{Observation, TargetRef};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Phase};
use anyhow::{Result, ensure};
use chrono::Utc;
use plan::Target;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const CONCURRENCY: usize = 4;
const BUDGET: Duration = Duration::from_secs(66);

pub fn capability() -> Capability {
    Capability::new("telemetry.quota_refresh","批量查询配额并入账",Effect::Refresh)
        .resource("sync")
        .description("仅查询已选择的目标和修订。将记录成功与失败，可能访问供应商的配额或余额接口。")
        .input(json!({"type":"object","additionalProperties":false,"required":["targets"],"properties":{
            "targets":{"type":"array","minItems":1,"maxItems":16,"uniqueItems":true,"items":{
                "type":"object","additionalProperties":false,"required":["id","revision"],"properties":{
                    "id":{"type":"string","minLength":1,"maxLength":256},
                    "revision":{"type":"string","minLength":1,"maxLength":256}}}}}}))
        .output(json!({"type":"object","required":["status","results","pending"]}))
}

pub fn valid_lane(lane: &str) -> bool {
    lane.strip_prefix("quota:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

/// The automatic lane can record a failed reading only when it identifies
/// this node's current native subscription. A collector cannot publish a
/// failure for a selected account or provider via the periodic path.
pub(super) fn check_current(queue: &Queue, sample: &Observation) -> Result<()> {
    sample.validate()?;
    ensure!(sample.app == queue.app, "wrong quota application");
    if let Some(target) = &sample.target {
        let expected = target.pool_ref.as_deref().map(|pool| {
            TargetRef::current_native(&queue.node, &queue.app, pool, target.plan.as_deref())
        });
        ensure!(
            sample.provider == "native"
                && expected.as_ref() == Some(target)
                && plan::known_status(&sample.status),
            "invalid current quota target"
        );
    } else {
        ensure!(
            sample.status == "ok" && !sample.metrics.is_empty(),
            "quota unavailable"
        );
    }
    Ok(())
}

fn checked(
    target: &Target,
    app: &str,
    reply: std::result::Result<Value, String>,
) -> Result<Observation> {
    let failure = |status: &str| {
        Observation::for_target(app, target.reference.clone(), &target.kind, status, vec![])
    };
    if !target.available {
        return failure(&target.status);
    }
    match reply {
        Err(code) => failure(if code == "plugin_timeout" {
            "timeout"
        } else {
            "unavailable"
        }),
        Ok(value) => {
            if let Ok(q) = serde_json::from_value::<Observation>(value)
                && q.validate().is_ok()
                && q.app == app
                && q.target.as_ref() == Some(&target.reference)
                && q.provider
                    == target
                        .reference
                        .provider_ref
                        .as_deref()
                        .unwrap_or(&target.kind)
                && plan::known_status(&q.status)
                && (q.status == "ok") != q.metrics.is_empty()
            {
                Ok(q)
            } else {
                failure("invalid_response")
            }
        }
    }
}

fn commit(
    queue: &mut Queue,
    target: &Target,
    sample: Observation,
    ctx: &mut Context,
) -> Result<Value> {
    let lane = target.lane();
    let mut item = Prepared {
        skip_upload: vec![],
        coverage: None,
        hub_id: None,
        cursor: None,
        checkpoint: None,
        count: 1,
        more: false,
        remaining: None,
        deferred: 0,
        batch: json!({"observations":[sample]}),
    };
    let retry =
        queue.stage_observation(&lane, &mut item, &sample.status, Utc::now().timestamp())?;
    let mut result = target.result(&sample.status);
    if let Some(at) = retry {
        result["retry_at"] = json!(at)
    }
    let status = collect::resume(queue, &lane, &mut |name, input| ctx.call(name, input));
    match status {
        Ok(v) if v["status"] == "ok" => result["recorded"] = json!(true),
        Ok(_) => result["status"] = json!("conflict"),
        Err(_) => {
            queue.failed(&lane, "quota_ingest_failed")?;
            result["status"] = json!("staged");
        }
    }
    Ok(result)
}

pub fn refresh(queue: &mut Queue, call: &Call, ctx: &mut Context) -> Result<Value> {
    let start = Instant::now();
    let targets = plan::select(
        queue,
        call,
        ctx.call("quota.targets", json!({}))?,
        Utc::now().timestamp(),
    )?;
    let preview = json!({"app":call.app,"targets":targets,"writes_ledger":true,"inference":false,
        "queues_upload":crate::queue::destination(call).is_some(),"concurrency":CONCURRENCY,
        "message":"仅查询所列目标。退避期间跳过联网查询，已有暂存只重试入账。"});
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(
        call.preview.as_ref() == Some(&preview),
        "target changed; preview again"
    );
    let width = ctx
        .resolutions()
        .and_then(|r| r["quota.query"]["parallel"].as_u64())
        .unwrap_or(0)
        .min(CONCURRENCY as u64) as usize;
    ensure!(width > 0, "host or quota query plugin needs an upgrade");
    let mut results = Vec::new();
    for chunk in targets.chunks(width) {
        let seconds = BUDGET.saturating_sub(start.elapsed()).as_secs().min(32);
        let inputs: Vec<_> = chunk
            .iter()
            .filter(|t| t.query() && seconds > 0)
            .map(Target::input)
            .collect();
        let mut replies = if inputs.is_empty() {
            vec![]
        } else {
            ctx.refresh_many("quota.query", &inputs, seconds)?
        }
        .into_iter();
        for target in chunk {
            let row = if target.staged {
                let resumed = collect::resume(queue, &target.lane(), &mut |name, input| {
                    ctx.call(name, input)
                });
                target.result(match resumed {
                    Ok(v) if v["status"] == "ok" => "replayed",
                    Ok(_) => "conflict",
                    Err(_) => "staged",
                })
            } else if let Some(at) = target.retry_at {
                let mut r = target.result("backoff");
                r["retry_at"] = json!(at);
                r
            } else if !target.available {
                let sample = checked(target, &call.app, Err(target.status.clone()))?;
                commit(queue, target, sample, ctx)?
            } else if seconds == 0 {
                target.result("deferred")
            } else {
                let reply = replies
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing target response"))?;
                let sample = checked(target, &call.app, reply)?;
                commit(queue, target, sample, ctx)?
            };
            results.push(row);
        }
    }
    let successes = results
        .iter()
        .filter(|r| r["status"] == "ok" || r["status"] == "replayed")
        .count();
    Ok(
        json!({"app":call.app,"pending":queue.count()?,"results":results,
        "status":if successes==results.len(){"ok"}else if successes>0{"partial"}else{"failed"}}),
    )
}
