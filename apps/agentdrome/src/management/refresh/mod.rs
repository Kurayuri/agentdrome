//! Manual collection is separate from the scheduler. The only effects here are
//! the four fixed requests below. The browser never selects an executable,
//! supplies a collector cursor or chooses a destination for the ledger.
mod read;
mod report;
#[cfg(test)]
mod tests;
mod write;

use super::{
    authority,
    contract::{Action, Context, Module, Plan, Risk, changed, decode},
    denied, invalid,
};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Refresh;

const READ: Action = Action::new(
    "refresh.sources",
    "用量与配额来源",
    "refresh.read",
    Risk::Read,
)
.application();
const NETWORK: Action = Action::new(
    "refresh.query",
    "联网查询单个目标（不入账）",
    "refresh.network",
    Risk::Privileged,
)
.application();
static ACTIONS: &[Action] = &[
    READ,
    Action::new("refresh.status", "读取配额观测", "refresh.read", Risk::Read).application(),
    Action::new(
        "refresh.targets",
        "核对配额目标",
        "refresh.read",
        Risk::Read,
    )
    .application(),
    NETWORK,
    Action::new(
        "refresh.record",
        "刷新所选目标并入账",
        "refresh.record",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "refresh.usage",
        "扫描本机用量并入账",
        "refresh.usage",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "refresh.native",
        "同步当前原生配额并入账",
        "refresh.record",
        Risk::Privileged,
    )
    .application(),
];

fn require(ctx: &Context<'_>, action: &Action, execute: bool) -> Outcome<()> {
    if authority::authorize(ctx.app, ctx.actor, action, ctx.scope, execute)? != ctx.revision {
        return Err(denied());
    }
    Ok(())
}

fn permissions(ctx: &Context<'_>, execute: bool) -> Outcome<()> {
    // The selected application can span several managed profiles. Check
    // again after waiting for the Core writer lock and reproducing the review.
    require(ctx, &READ, execute)?;
    if matches!(ctx.action.id, "refresh.native" | "refresh.record") {
        require(ctx, &NETWORK, execute)?;
    }
    if execute {
        ctx.check()?;
    }
    Ok(())
}

fn check_scope(ctx: &Context<'_>, app: &str) -> Outcome<()> {
    if ctx.scope.app != app || ctx.scope.instance != "default" {
        return Err(invalid());
    }
    Ok(())
}

fn unavailable() -> Fault {
    Fault::new(
        "unavailable",
        "This source or its reviewed handler is unavailable",
    )
}

fn uncertain() -> Fault {
    Fault::new("outcome_unknown", "Check the target ledger before retrying")
}

fn effect_error(e: Fault) -> Fault {
    match e.code.as_str() {
        "conflict" => changed(),
        "forbidden" | "reauthentication_required" => e,
        _ => uncertain(),
    }
}

#[async_trait]
impl Module for Refresh {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let generation = ctx.app.core.generation().await;
        let data = read::query(ctx, generation, input).await?;
        ctx.check()?;
        if ctx.app.core.generation().await != generation {
            return Err(changed());
        }
        Ok(data)
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        permissions(ctx, false)?;
        let request = write::Request::parse(ctx, input)?;
        request.preview(ctx).await
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        permissions(ctx, true)?;
        let request = write::Request::parse(ctx, input)?;
        request.apply(ctx, plan.guard).await
    }
}
