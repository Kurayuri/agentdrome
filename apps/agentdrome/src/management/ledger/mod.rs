//! The target owns its archives, UTC maintenance and delivery queues. Backup
//! files and quarantine batches never cross the peer boundary.
mod change;
mod inspect;
mod project;
#[cfg(test)]
mod tests;

use super::{
    authority,
    contract::{Action, Context, Module, Plan, Risk, changed, decode},
    denied, invalid,
};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Ledger;

const ARCHIVES: Action = Action::new(
    "ledger.backups",
    "列出目标账本备份",
    "ledger.archives",
    Risk::Read,
);
const READ: Action =
    Action::new("ledger.sources", "查看账本来源", "ledger.read", Risk::Read).application();
static ACTIONS: &[Action] = &[
    ARCHIVES,
    Action::new(
        "ledger.backup",
        "备份目标完整账本",
        "ledger.backup",
        Risk::Privileged,
    ),
    Action::new(
        "ledger.recover",
        "合并目标账本备份",
        "ledger.recover",
        Risk::Privileged,
    ),
    READ,
    Action::new("ledger.summary", "核对来源统计", "ledger.read", Risk::Read).application(),
    Action::new(
        "ledger.exclusions",
        "核对报表排除项",
        "ledger.read",
        Risk::Read,
    )
    .application(),
    Action::new("ledger.delivery", "查看投递队列", "ledger.read", Risk::Read).application(),
    Action::new("ledger.conflicts", "查看隔离项", "ledger.read", Risk::Read).application(),
    Action::new(
        "ledger.compact",
        "压缩完整 UTC 日用量",
        "ledger.compact",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "ledger.purge",
        "清理完整 UTC 日用量",
        "ledger.purge",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "ledger.retry",
        "重试单条隔离记录",
        "ledger.retry",
        Risk::Privileged,
    )
    .application(),
];

// A filter narrows a query, not a grant. Source rows, daily aggregates,
// archives and queue lanes combine instances including legacy records.
fn check_app(ctx: &Context<'_>, app: &str) -> Outcome<()> {
    if ctx.scope.app != app || ctx.scope.instance != "default" {
        return Err(invalid());
    }
    Ok(())
}

fn permit(ctx: &Context<'_>, execute: bool) -> Outcome<()> {
    let read = match ctx.action.id {
        "ledger.backup" | "ledger.recover" => &ARCHIVES,
        _ => &READ,
    };
    if authority::authorize(ctx.app, ctx.actor, read, ctx.scope, execute)? != ctx.revision {
        return Err(denied());
    }
    if execute {
        ctx.check()?;
    }
    Ok(())
}

fn unavailable() -> Fault {
    Fault::new(
        "unavailable",
        "Cannot read the target ledger or delivery state",
    )
}

fn uncertain() -> Fault {
    Fault::new(
        "outcome_unknown",
        "Check target ledger and delivery state before retrying",
    )
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn source_id(source: &str) -> Outcome<()> {
    agentdrome_metrics::text(source).map_err(|_| invalid())
}

#[async_trait]
impl Module for Ledger {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let generation = ctx.app.core.generation().await;
        let mut result = inspect::query(ctx, generation, input).await?;
        if ctx.app.core.generation().await != generation {
            return Err(changed());
        }
        ctx.check()?;
        result["generation"] = json!(generation);
        result["node"] = json!(ctx.app.core.node.id);
        if ctx.action.app_scoped {
            result["app"] = json!(ctx.scope.app);
        }
        Ok(result)
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        permit(ctx, false)?;
        change::Write::parse(ctx, input)?.preview(ctx).await
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        permit(ctx, true)?;
        change::Write::parse(ctx, input)?
            .apply(ctx, plan.guard)
            .await
    }
}
