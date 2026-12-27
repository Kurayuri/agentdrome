//! Operator-owned native CLI instances. A preview binds one immutable record,
//! process incarnation, target generation, executable and workspace.
mod catalog;
mod integrations;
mod launch;
mod protocol;
mod resume;
mod runtime;
mod workspace;

use super::{
    authority,
    contract::{Action, Context, Module, Owner, Plan, Risk, changed, decode},
    denied, invalid, login, storage,
};
use agentdrome_contracts::Outcome;
use async_trait::async_trait;
pub(super) use catalog::references_account;
use catalog::{Catalog, Instance, Mode, Settings};
use launch::{Launch, adapter};
use protocol::{Client, unavailable};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

use integrations::{Extension, Purpose};
pub(super) use integrations::{proxy_preview, proxy_start};
pub(super) use resume::{
    RolloutStamp, resume_preview, resume_start, rollout_stamp, workspace, workspaces,
};
pub use runtime::Runtime;

const APP: &str = "codex";
pub struct Instances;
const START: Action = Action::new(
    "instances.start",
    "启动受管实例",
    "instances.control",
    Risk::Privileged,
)
.scoped();
static ACTIONS: &[Action] = &[
    Action::new(
        "instances.list",
        "查看受管实例",
        "instances.read",
        Risk::Read,
    )
    .scoped(),
    Action::new(
        "instances.output",
        "读取本次实例输出",
        "instances.output",
        Risk::SensitiveRead,
    )
    .scoped(),
    Action::new(
        "instances.create",
        "创建受管实例",
        "instances.manage",
        Risk::Privileged,
    )
    .scoped(),
    START,
    Action::new(
        "instances.stop",
        "停止受管实例",
        "instances.control",
        Risk::Privileged,
    )
    .scoped(),
    Action::new(
        "instances.restart",
        "重新启动受管实例",
        "instances.control",
        Risk::Privileged,
    )
    .scoped(),
    Action::new(
        "instances.delete",
        "删除受管实例",
        "instances.manage",
        Risk::Privileged,
    )
    .scoped(),
    Action::new(
        "instances.send",
        "向实例发送一轮消息",
        "instances.interact",
        Risk::Privileged,
    )
    .scoped(),
];

/// Only a reviewed, in-process routing module can provide this object. A lease
/// follows the child and is dropped before a stop or restart is acknowledged.
pub(super) trait Route: Send + Sync {
    fn configure(&self, cmd: &mut Command) -> Outcome<()>;
    fn verify_config(&self, config: &Value) -> Outcome<()>;
    fn home(&self) -> &Path;
    fn model(&self) -> &str;
    fn provider(&self) -> &str;
    fn check(&self) -> Outcome<()>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    app: String,
    instance: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    app: String,
    instance: Uuid,
    run: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendText {
    app: String,
    instance: Uuid,
    run: Uuid,
    text: String,
}

fn scope(ctx: &Context<'_>, app: &str, id: Option<Uuid>) -> Outcome<()> {
    let instance = id.map_or_else(|| "default".to_owned(), |i| i.to_string());
    if app != APP || ctx.scope.app != app || ctx.scope.instance != instance {
        return Err(invalid());
    }
    Ok(())
}

fn message(text: &str) -> Outcome<()> {
    if text.trim().is_empty()
        || text.len() > 4096
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(invalid());
    }
    Ok(())
}

fn target(ctx: &Context<'_>, input: Value) -> Outcome<(Target, Option<String>)> {
    let (target, text) = if ctx.action.id == "instances.send" {
        let command: SendText = decode(input)?;
        message(&command.text)?;
        (
            Target {
                app: command.app,
                instance: command.instance,
                run: Some(command.run),
            },
            Some(command.text),
        )
    } else {
        (decode::<Target>(input)?, None)
    };
    scope(ctx, &target.app, Some(target.instance))?;
    Ok((target, text))
}

async fn plan(
    ctx: &Context<'_>,
    row: &Instance,
    target: &Target,
    purpose: Purpose,
) -> Outcome<Plan> {
    let processes = &ctx.app.management.instances;
    let run = processes.status(row.id)?;
    if run.as_ref().map(|r| r.id) != target.run {
        return Err(changed());
    }
    let running = run.as_ref().is_some_and(|r| r.running);
    let action = if purpose != Purpose::Ordinary {
        START.id
    } else {
        ctx.action.id
    };
    let (impact, recovery) = match action {
        "instances.start"
            if !running && purpose == Purpose::Proxy && row.settings.mode == Mode::Interactive =>
        {
            (
                "本次使用独立代理和只读会话。",
                "停止即撤销本次代理，普通启动仍使用原账号。",
            )
        }
        "instances.start"
            if !running && purpose == Purpose::Resume && row.settings.mode == Mode::Interactive =>
        {
            (
                "从已核准的恢复副本派生临时分支，不自动发送任何消息。",
                "停止实例即可释放分支，恢复副本保持原样。",
            )
        }
        "instances.start" if !running && purpose == Purpose::Ordinary => (
            "核对账号后启动独立的 Codex 客户端，不发送消息。",
            "停止实例即可释放客户端。",
        ),
        "instances.restart" if running => (
            "停止当前进程并以原账号启动新会话。本次代理与旧输出将被释放。",
            "启动失败会保留实例配置，可重新核对后启动。",
        ),
        "instances.stop" if running => (
            "结束当前进程，正在进行的消息可能中断。",
            "再次启动将创建新会话，不会重发消息。",
        ),
        "instances.delete" if !running => (
            "删除实例配置和临时输出，保留账号与工作目录。",
            "可以重新创建实例。",
        ),
        "instances.send"
            if running
                && row.settings.mode == Mode::Interactive
                && run.as_ref().is_some_and(|r| !r.busy) =>
        {
            (
                "仅向本次会话发送一条文字消息，可能产生费用。已隐藏消息正文。",
                "已发送的消息无法撤回，不会自动重发。",
            )
        }
        _ => return Err(changed()),
    };
    let generation = ctx.app.core.generation().await;
    let mut review = row.settings.review(row.id, impact, recovery);
    if let Some(current) = &run {
        review["before"] = json!({"id":current.id,"status":if running {"运行中"} else {"已退出"},
            "model":current.model,"provider":if current.proxy {"本次代理"} else {"原账号"}});
    }
    let mut guard = json!({"record":row,"run":run,"generation":generation,"purpose":purpose});
    if matches!(
        action,
        "instances.start" | "instances.restart" | "instances.send"
    ) {
        row.settings.verify(ctx, false).await?;
        ctx.app
            .core
            .admit_local(generation, &[adapter(row)], || Ok(()))
            .await?;
        guard["binary"] = Launch::inspect(ctx, row)?.guard();
        review["executable"] = json!("Codex CLI · app-server · 只读");
        if action != "instances.send" {
            processes.capacity(row.id)?;
        }
    }
    Ok(Plan::new(review, guard))
}

async fn execute(
    ctx: &Context<'_>,
    row: &Instance,
    guard: Value,
    extension: Extension<'_>,
    text: Option<String>,
) -> Outcome<Value> {
    let runtime = &ctx.app.management.instances;
    let generation = guard["generation"].as_u64().ok_or_else(changed)?;
    let previous = runtime.status(row.id)?;
    let run = || previous.as_ref().map(|r| r.id).ok_or_else(changed);
    let (route, fork) = match extension {
        Extension::None => (None, None),
        Extension::Proxy(route) => (Some(route), None),
        Extension::Resume(fork) => (None, Some(fork)),
    };
    let proxy = route.is_some();
    let external = proxy || fork.is_some();
    if ctx.action.id == "instances.stop" {
        ctx.check()?;
        runtime.stop(row.id, run()?).await?;
        return row.row(ctx);
    }
    let live = !(proxy || text.is_some() && previous.as_ref().is_some_and(|r| r.proxy));
    row.settings.verify(ctx, live).await?;
    let check = || {
        ctx.check()?;
        if external
            && authority::authorize(ctx.app, ctx.actor, &START, ctx.scope, true)? != ctx.revision
        {
            return Err(denied());
        }
        let launch = Launch::inspect(ctx, row)?;
        if launch.guard() != guard["binary"] {
            return Err(changed());
        }
        Ok(launch)
    };
    let requirements = [adapter(row)];
    ctx.app
        .core
        .admit_local(generation, &requirements, check)
        .await?;
    if json!(runtime.status(row.id)?) != guard["run"] {
        return Err(changed());
    }
    if let Some(text) = text {
        runtime
            .send(ctx, row.id, run()?, text, &guard["binary"])
            .await?;
    } else {
        if ctx.action.id == "instances.restart" {
            runtime.stop(row.id, run()?).await?;
        }
        let (mut client, home) = ctx
            .app
            .core
            .admit_local(generation, &requirements, || {
                let launch = check()?;
                Ok((Client::spawn(&launch, row, route)?, launch.home))
            })
            .await?;
        timeout(Duration::from_secs(10), client.initialize(&home, row, fork))
            .await
            .map_err(|_| unavailable())??;
        ctx.app
            .core
            .admit_local(generation, &requirements, || {
                check()?;
                runtime.register(ctx, row.id, client, guard["binary"].clone())
            })
            .await?;
    }
    row.row(ctx)
}

#[async_trait]
impl Module for Instances {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let table = Catalog::load(ctx)?;
        match ctx.action.id {
            "instances.list" => {
                let request: List = decode(input)?;
                scope(ctx, &request.app, request.instance)?;
                table.list(ctx, request.instance)
            }
            "instances.output" => {
                let (target, _) = target(ctx, input)?;
                table.owned(&ctx.actor.owner, target.instance)?;
                ctx.app.management.instances.output(
                    ctx,
                    target.instance,
                    target.run.ok_or_else(invalid)?,
                )
            }
            _ => Err(invalid()),
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let table = Catalog::load(ctx)?;
        if ctx.action.id == "instances.create" {
            let settings: Settings = decode(input)?;
            scope(ctx, &settings.app, None)?;
            return table.preview(ctx, &settings).await;
        }
        let (target, _) = target(ctx, input)?;
        let row = table.owned(&ctx.actor.owner, target.instance)?;
        plan(ctx, row, &target, Purpose::Ordinary).await
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, draft: Plan) -> Outcome<Value> {
        if self.preview(ctx, input.clone()).await?.guard != draft.guard {
            return Err(changed());
        }
        let table = Catalog::load(ctx)?;
        if ctx.action.id == "instances.create" {
            return table.create(ctx, decode(input)?);
        }
        let (target, text) = target(ctx, input)?;
        if ctx.action.id == "instances.delete" {
            return table.delete(ctx, target.instance);
        }
        let row = table.owned(&ctx.actor.owner, target.instance)?;
        execute(ctx, row, draft.guard, Extension::None, text).await
    }
}

#[cfg(test)]
mod tests;
