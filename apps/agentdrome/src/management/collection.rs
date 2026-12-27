//! A small first vertical slice. The v1 scheduler still owns settings, the
//! optimistic revision, and the single worker. No second timer is introduced.
use super::{contract::*, denied, invalid};
use crate::local::Schedule;
use agentdrome_contracts::Outcome;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Collection;
static ACTIONS: &[Action] = &[
    Action::new(
        "collection.status",
        "采集计划与执行记录",
        "collection.read",
        Risk::Read,
    ),
    Action::new(
        "collection.schedule",
        "调整本机用量采集",
        "collection.write",
        Risk::Change,
    ),
    Action::new(
        "collection.quota",
        "调整联网配额采集",
        "collection.quota",
        Risk::Privileged,
    ),
    Action::new(
        "collection.pause",
        "暂停采集",
        "collection.write",
        Risk::Change,
    ),
    Action::new(
        "collection.resume",
        "恢复本机用量采集",
        "collection.write",
        Risk::Change,
    ),
    Action::new(
        "collection.resume_quota",
        "恢复联网配额采集",
        "collection.quota",
        Risk::Privileged,
    ),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    revision: u64,
    schedule: Schedule,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: u64,
}

#[async_trait]
impl Module for Collection {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        empty(&input)?;
        ctx.app
            .management
            .console()?
            .controls
            .collection(ctx.app.core.store())
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let request = match ctx.action.id {
            "collection.schedule" | "collection.quota" => {
                let Configure { revision, schedule } = decode(input)?;
                if schedule.quota && ctx.action.id != "collection.quota" {
                    return Err(denied());
                }
                json!({"action":"configure", "revision":revision, "schedule":schedule})
            }
            "collection.pause" | "collection.resume" | "collection.resume_quota" => {
                let Revision { revision } = decode(input)?;
                json!({"action":"pause", "revision":revision, "paused":ctx.action.id == "collection.pause"})
            }
            _ => return Err(invalid()),
        };
        let controls = &ctx.app.management.console()?.controls;
        let diff = controls.managed_schedule(ctx.app.core.store(), request.clone(), None)?;
        if !ctx.action.verified()
            && ctx.action.id != "collection.pause"
            && (diff["before"]["requires_quota"] == true || diff["after"]["requires_quota"] == true)
        {
            return Err(denied());
        }
        let mut review = diff.clone();
        review["impact"] = json!("下一次调度使用目标节点的生效设置，正在执行的任务不会重发。");
        review["recovery"] = json!("重新选择原采集设置并确认，或暂停后续调度。");
        Ok(Plan::new(review, json!({"request":request,"diff":diff})))
    }

    async fn apply(&self, ctx: &Context<'_>, _input: Value, plan: Plan) -> Outcome<Value> {
        let revision = plan.guard["diff"]["after"]["revision"]
            .as_u64()
            .ok_or_else(invalid)?;
        let lease = super::schedule::Lease::issue(ctx, revision)?;
        ctx.app.management.console()?.controls.managed_schedule(
            ctx.app.core.store(),
            plan.guard["request"].clone(),
            Some((&plan.guard["diff"], lease)),
        )
    }
}
