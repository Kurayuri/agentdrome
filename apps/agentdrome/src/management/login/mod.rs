//! Target-owned, session-scoped native login. Account creation, official
//! authorization, verification and selecting a profile are separate acts.
mod accounts;
mod binding;
mod codex;
mod proof;
mod runner;
mod sessions;

use super::{
    authority,
    contract::{self, Action, Context, Module, Plan, Risk, changed, decode},
    denied, invalid, storage,
};
use crate::host::App;
use agentdrome_contracts::Outcome;
use async_trait::async_trait;
use binding::Bindings;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) use binding::{bound, bound_revision};
pub use sessions::Sessions;

pub struct Login;
static ACTIONS: &[Action] = &[
    Action::new("login.list", "查看受管登录账号", "login.read", Risk::Read).application(),
    Action::new(
        "login.create",
        "登记本机原生账号",
        "login.manage",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "login.start",
        "发起官方登录",
        "login.manage",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "login.verify",
        "回读目标登录身份",
        "login.manage",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "login.status",
        "查看本次登录进度",
        "login.manage",
        Risk::SensitiveRead,
    )
    .application(),
    Action::new("login.cancel", "取消本次登录", "login.manage", Risk::Change).application(),
    Action::new(
        "login.select",
        "切换受管账号",
        "login.manage",
        Risk::Privileged,
    )
    .application(),
    Action::new(
        "login.bind",
        "核实并选择账号",
        "login.manage",
        Risk::Privileged,
    )
    .application(),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    app: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    app: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    app: String,
    id: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    app: String,
    attempt_id: Uuid,
}

fn scope(ctx: &Context<'_>, app: &str) -> Outcome<()> {
    accounts::spec(app)?;
    if app != ctx.scope.app || ctx.scope.instance != "default" {
        return Err(invalid());
    }
    Ok(())
}

fn attempt(ctx: &Context<'_>, input: Value) -> Outcome<Uuid> {
    let session: Session = decode(input)?;
    scope(ctx, &session.app)?;
    Ok(session.attempt_id)
}

fn label(ctx: &Context<'_>, input: Value) -> Outcome<String> {
    let new: New = decode(input)?;
    scope(ctx, &new.app)?;
    let name = new.name.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(name.to_owned())
}

async fn target(ctx: &Context<'_>, input: Value) -> Outcome<(accounts::Account, u64)> {
    let target: Target = decode(input)?;
    scope(ctx, &target.app)?;
    let generation = ctx.app.core.generation().await;
    let item = accounts::get(ctx.app, &target.app, &target.id, generation).await?;
    if item.revision != target.revision {
        return Err(changed());
    }
    Ok((item, generation))
}

#[async_trait]
impl Module for Login {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let sessions = &ctx.app.management.login;
        match ctx.action.id {
            "login.list" => {
                let list: List = decode(input)?;
                scope(ctx, &list.app)?;
                let current = Bindings::load(ctx.app, ctx.actor, &list.app)?;
                let accounts = accounts::list(ctx.app, &list.app).await?;
                let rows: Vec<_> = accounts.iter().map(|item| current.row(item)).collect();
                Ok(json!({"accounts":rows,"attempt_id":sessions.recent(ctx)?}))
            }
            "login.status" => sessions.status(ctx, attempt(ctx, input)?),
            _ => Err(invalid()),
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        match ctx.action.id {
            "login.create" => {
                let name = label(ctx, input)?;
                Ok(Plan::new(
                    json!({"app":ctx.scope.app,"account":name,
                    "impact":"仅在目标账号库登记独立账号。登录与选择需要分别确认。"}),
                    accounts::preview(ctx, &name).await?,
                ))
            }
            "login.select" => {
                let (account, _) = target(ctx, input).await?;
                if bound_revision(ctx.app, ctx.actor, &account.app, &account.id).await?
                    != account.revision
                {
                    return Err(changed());
                }
                Bindings::load(ctx.app, ctx.actor, &ctx.scope.app)?.switch_preview(&account)
            }
            "login.start" | "login.verify" => {
                let (account, generation) = target(ctx, input).await?;
                let impact = match (ctx.action.id, account.app.as_str()) {
                    ("login.start", "codex") => {
                        "在独立目录运行官方 Codex 设备授权。客户端将联网，已有登录文件不会被覆盖。"
                    }
                    ("login.start", "agy") => {
                        "需要在目标机的官方客户端中交互。自动回读状态，系统钥匙串可能共享，无法单独绑定。"
                    }
                    _ => "在目标机的受管目录回读登录状态。不会发起新登录、查询额度或发送模型请求。",
                };
                Ok(Plan::new(
                    json!({"app":account.app,"account":account.name,
                    "id":account.id,"revision":account.revision,"impact":impact}),
                    json!({"account":account,"generation":generation}),
                ))
            }
            "login.cancel" => {
                let id = attempt(ctx, input)?;
                let mut review = ctx.app.management.login.cancel(ctx, id, false)?;
                review["impact"] =
                    json!("停止等待并关闭本次授权进程。已在官方客户端完成的登录不会被清除。");
                Ok(Plan::new(review, Value::Null))
            }
            "login.bind" => {
                let id = attempt(ctx, input)?;
                Bindings::load(ctx.app, ctx.actor, &ctx.scope.app)?
                    .preview(ctx, id)
                    .await
            }
            _ => Err(invalid()),
        }
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let sessions = &ctx.app.management.login;
        match ctx.action.id {
            "login.create" => {
                let name = label(ctx, input)?;
                Ok(json!(accounts::create(ctx, &name, plan.guard).await?))
            }
            "login.select" => {
                let (account, _) = target(ctx, input).await?;
                let current = Bindings::load(ctx.app, ctx.actor, &ctx.scope.app)?;
                if current.switch_preview(&account)?.guard != plan.guard {
                    return Err(changed());
                }
                ctx.check()?;
                if bound(ctx.app, ctx.actor, &account.app, &account.id).await? != account.revision {
                    return Err(changed());
                }
                current.select(ctx, &account)
            }
            "login.start" | "login.verify" => {
                let (account, generation) = target(ctx, input).await?;
                if plan.guard != json!({"account":account,"generation":generation}) {
                    return Err(changed());
                }
                sessions.start(ctx, account, generation)
            }
            "login.cancel" => sessions.cancel(ctx, attempt(ctx, input)?, true),
            "login.bind" => {
                let id = attempt(ctx, input)?;
                Bindings::load(ctx.app, ctx.actor, &ctx.scope.app)?
                    .apply(ctx, id, plan)
                    .await
            }
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests;
