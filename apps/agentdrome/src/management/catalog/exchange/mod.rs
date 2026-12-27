//! Public provider metadata is portable, approval to use an account is not.
//! Native selection is separately authorized from editing this directory.
mod selection;
mod transfer;

use super::*;
use crate::management::login;

#[rustfmt::skip]
pub(super) fn actions() -> Vec<Action> {
    vec![
        action("exchange.presets", "查看内置供应商模板", "providers.read", Risk::Read),
        action("exchange.export", "读取供应商公开配置", "providers.read", Risk::Read),
        action("exchange.selection", "查看原生默认选择与备份", "providers.read", Risk::SensitiveRead),
        action("exchange.copy", "复用公开配置到本机账号", "providers.exchange", Risk::Privileged),
        action("exchange.import", "导入公开供应商清单", "providers.exchange", Risk::Privileged),
        action("exchange.alias", "更新显示别名", "providers.exchange", Risk::Privileged),
        action("exchange.native", "登记订阅供应商", "providers.exchange", Risk::Privileged),
        action("exchange.remove", "移除订阅供应商", "providers.exchange", Risk::Privileged),
        action("exchange.activate", "启用原生默认供应商", "providers.activate", Risk::Privileged),
        action("exchange.deactivate", "清除受管 CLI 选择", "providers.activate", Risk::Privileged),
        action("exchange.rollback", "回退原生供应商选择", "providers.activate", Risk::Privileged),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: Uuid,
    revision: u64,
}

fn public(row: &Value) -> Value {
    fields(
        row,
        &[
            "id",
            "app",
            "revision",
            "name",
            "account_id",
            "protocol",
            "model",
            "base_url",
        ],
    )
}

fn local(row: &Value, app: &str) -> bool {
    row["app"] == app && row["custody"] == "local" && row["assigned"] == false
}

async fn provider(ctx: &Context<'_>, target: &Target, generation: u64) -> Outcome<Value> {
    let directory = read(ctx, "providers", "provider.list", json!({}), generation).await?;
    let row = rows(&directory, "providers")?
        .iter()
        .find(|row| row["id"] == json!(target.id))
        .ok_or_else(changed)?;
    if !local(row, &ctx.scope.app) || row["revision"] != target.revision {
        return Err(changed());
    }
    Ok(public(row))
}

// Recheck the destination at both preview and apply. A previously existing
// key has no remote destination until explicitly approved for this operator.
async fn authorized(ctx: &Context<'_>, row: &Value, generation: u64) -> Outcome<u64> {
    let id: Uuid = decode(row["account_id"].clone())?;
    let account = accounts::get(ctx, id, generation).await?;
    let revision = account["revision"].as_u64().ok_or_else(changed)?;
    if account["custody"] != "local" {
        return Err(denied());
    }
    if row["protocol"] == "native" {
        if account["kind"] != "native"
            || login::bound_revision(ctx.app, ctx.actor, &ctx.scope.app, &id.to_string()).await?
                != revision
        {
            return Err(denied());
        }
    } else {
        if account["kind"] != "api_key" || account["status"] != "ready" {
            return Err(denied());
        }
        if !ctx.actor.local_to(ctx.app)
            && providers::handoff_destination(ctx, &account)?
                != Some(fields(row, &["protocol", "base_url"]))
        {
            return Err(denied());
        }
    }
    Ok(revision)
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    match ctx.action.id {
        "exchange.selection" => {
            empty(&input)?;
            selection::history(ctx, generation).await
        }
        _ => transfer::query(ctx, input, generation).await,
    }
}

struct Command {
    write: Write<'static>,
    expected: Value,
}

async fn prepare(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Command> {
    if ctx.action.id == "exchange.import" {
        target::require(ctx, generation, "accounts", "account.import", Effect::Write).await?;
    }
    if matches!(ctx.action.id, "exchange.activate" | "exchange.rollback") {
        target::require(ctx, generation, "providers", "provider.get", Effect::Read).await?;
        target::require(ctx, generation, "accounts", "account.get", Effect::Read).await?;
    }
    if ctx.action.permission == "providers.activate" {
        selection::prepare(ctx, input, generation).await
    } else {
        transfer::prepare(ctx, input, generation).await
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let cmd = prepare(ctx, input, generation).await?;
    let draft = cmd.write.preview(ctx).await?;
    let restored = selection::restored_default(ctx, &draft, generation).await?;
    let mut review = if ctx.action.permission == "providers.activate" {
        selection::review(ctx, &cmd.expected, &draft)?
    } else {
        transfer::review(ctx, &cmd.expected, &draft)?
    };
    if !restored.is_null() {
        review["default_route"] = restored.clone();
    }
    review["app"] = json!(ctx.scope.app);
    Ok(Plan::new(
        review,
        json!({"generation":generation,"restored":restored,"expected":cmd.expected,"draft":draft}),
    ))
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    if plan.guard["generation"] != generation {
        return Err(changed());
    }
    let cmd = prepare(ctx, input, generation).await?;
    if plan.guard["expected"] != cmd.expected {
        return Err(changed());
    }
    let draft = &plan.guard["draft"];
    if selection::restored_default(ctx, draft, generation).await? != plan.guard["restored"] {
        return Err(changed());
    }
    let result = cmd.write.apply(ctx, draft).await?;
    if ctx.action.permission == "providers.activate" {
        selection::verified(ctx, draft, &result)
    } else {
        transfer::verified(ctx, draft, &result)
    }
}
