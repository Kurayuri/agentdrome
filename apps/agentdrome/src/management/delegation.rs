//! A node may change its grant to the currently pinned hub. In particular,
//! the hub can never use a delegated action to grant itself another action.
use super::{
    authority::{self, Delegation},
    contract::*,
    denied, storage,
};
use agentdrome_contracts::{Audit, Outcome, Role, now};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub struct Delegates;
static ACTIONS: &[Action] = &[
    Action::new(
        "delegation.view",
        "查看本机委托",
        "delegation.read",
        Risk::Read,
    )
    .local(),
    Action::new(
        "delegation.set",
        "调整中心委托",
        "delegation.manage",
        Risk::Privileged,
    )
    .local(),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    revision: u64,
    scopes: BTreeSet<String>,
}

fn proposal(ctx: &Context<'_>, input: Value) -> Outcome<(Delegation, Delegation)> {
    if ctx.app.core.node.role != Role::Node {
        return Err(denied());
    }
    let hub = ctx.app.network.hub_identity().ok_or_else(denied)?;
    let Change { revision, scopes } = decode(input)?;
    let before = Delegation::load(ctx.app)?;
    if before.revision != revision {
        return Err(changed());
    }
    let after = before.replace(Some(hub), scopes)?;
    Ok((before, after))
}

#[async_trait]
impl Module for Delegates {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        empty(&input)?;
        let grant = Delegation::load(ctx.app)?;
        let hub = ctx.app.network.hub_identity();
        Ok(
            json!({"permissions":authority::permissions(), "grant":grant, "hub":hub,
            "active": hub.is_some() && hub == grant.destination && !grant.scopes.is_empty()}),
        )
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let (before, after) = proposal(ctx, input)?;
        Ok(Plan::new(
            json!({"before":before,"after":after,
            "impact":"中心仅能执行勾选的动作。变更会使旧预演失效，并暂停该中心原委托下的采集和付费探测计划。",
            "recovery":"从节点本机再次修改委托，清空全部权限可撤回委托。"}),
            json!(after),
        ))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let (_, after) = proposal(ctx, input)?;
        if plan.guard != json!(after) {
            return Err(changed());
        }
        ctx.check()?;
        ctx.app
            .core
            .store()
            .set_with_audit(
                authority::KEY,
                &after,
                &Audit {
                    id: Uuid::new_v4().to_string(),
                    at: now(),
                    operation: None,
                    capability: "delegation.changed".into(),
                    app: String::new(),
                    instance: "default".into(),
                    status: "ok".into(),
                    plugin: "host".into(),
                    message: String::new(),
                },
            )
            .map_err(storage)?;
        ctx.app
            .management
            .console()?
            .controls
            .recheck_schedule(ctx.app.core.store())?;
        let actual = Delegation::load(ctx.app)?;
        if actual != after {
            return Err(changed());
        }
        Ok(json!(actual))
    }
}
