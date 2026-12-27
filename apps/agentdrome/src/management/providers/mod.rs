//! A target-owned catalog and per-process proxy launch. No endpoint accepts
//! a plugin name, command line, arbitrary configuration, path or launch token.
mod catalog;
mod credential;
mod launch;
mod routing;

pub(super) use credential::{
    address, handoff_destination, handoff_reauthorized, handoff_references, retain_destination,
};

use super::{
    authority,
    contract::{Action, Context, Module, Plan, Risk, changed, decode, empty},
    denied, instances, invalid, storage, unavailable,
};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Providers;
pub(super) const REAPPROVE: &str = "providers.reapprove";

const fn read(id: &'static str, title: &'static str) -> Action {
    Action::new(id, title, "providers.read", Risk::Read).application()
}

const fn manage(id: &'static str, title: &'static str, permission: &'static str) -> Action {
    Action::new(id, title, permission, Risk::Privileged).application()
}

static ACTIONS: &[Action] = &[
    read("providers.directory", "查看供应商、模型与本机 API 账号"),
    read("providers.revisions", "查看供应商历史版本"),
    read("providers.models", "查看已保存的模型目录"),
    read("providers.status", "查看代理路由"),
    read("providers.history", "查看代理尝试记录"),
    read("providers.callers", "查看代理调用方与限额"),
    read("providers.audit", "查看调用方尝试与准入结果"),
    read("providers.compare", "离线比较路由策略"),
    manage(
        "providers.credential",
        "保存目标节点 API 凭据",
        "providers.credentials",
    ),
    manage("providers.save", "保存供应商与模型", "providers.catalog"),
    manage("providers.remove", "移除供应商", "providers.catalog"),
    manage(
        "providers.restore",
        "恢复供应商历史版本",
        "providers.catalog",
    ),
    manage("providers.probe", "检查供应商连通性", "providers.network"),
    manage(
        "providers.discover",
        "联网刷新模型目录",
        "providers.network",
    ),
    manage("providers.configure", "设置按次代理", "providers.configure"),
    manage(REAPPROVE, "重新核准原代理的协议实现", "providers.configure"),
    manage("providers.disable", "停用按次代理", "providers.configure"),
    manage("providers.caller", "保存代理调用限额", "providers.callers"),
    manage("providers.revoke", "撤销代理调用方", "providers.callers"),
    Action::new(
        "providers.start",
        "仅本次经代理启动",
        "providers.start",
        Risk::Privileged,
    )
    .scoped(),
];

/// The target chooses every v1 capability. Resolve against the checked-in
/// bundled contract at both preview and apply, with one outer confirmation.
struct Write {
    req: Invoke,
    plugin: &'static str,
    effect: Effect,
}

impl Write {
    fn new(ctx: &Context<'_>, plugin: &'static str, capability: &str, input: Value) -> Self {
        Self {
            req: Invoke::new(capability, input).app(&ctx.scope.app),
            plugin,
            effect: if plugin == "models" {
                Effect::Refresh
            } else {
                Effect::Write
            },
        }
    }

    async fn preview(&self, ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
        ctx.app
            .core
            .builtin_preview(&self.req, self.plugin, generation, self.effect.clone())
            .await
    }

    async fn apply(self, ctx: &Context<'_>, guard: &Guard) -> Outcome<Value> {
        self.apply_checked(ctx, guard, || Ok(())).await
    }

    async fn apply_checked(
        self,
        ctx: &Context<'_>,
        guard: &Guard,
        verify: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        ctx.check()?;
        ctx.app
            .core
            .builtin_apply(
                &self.req,
                self.plugin,
                guard.generation,
                self.effect,
                &guard.preview,
                || {
                    verify()?;
                    ctx.check()
                },
            )
            .await
    }
}

#[derive(Deserialize)]
struct Guard {
    generation: u64,
    preview: Value,
}

async fn query(
    ctx: &Context<'_>,
    plugin: &str,
    capability: &str,
    input: Value,
    generation: u64,
) -> Outcome<Value> {
    let req = Invoke::new(capability, input).app(&ctx.scope.app);
    ctx.app.core.builtin_query(&req, plugin, generation).await
}

fn fields(value: &Value, allowed: &[&str]) -> Value {
    Value::Object(
        allowed
            .iter()
            .filter_map(|&key| value.get(key).map(|field| (key.to_string(), field.clone())))
            .collect(),
    )
}

fn rows<'a>(value: &'a Value, key: &str) -> Outcome<&'a [Value]> {
    value[key].as_array().map(Vec::as_slice).ok_or_else(changed)
}

// After the inner write completed, an unavailable or conflicting readback
// cannot be described as a failed operation. The operator must verify state
// on the target before making another change.
fn unconfirmed() -> Fault {
    Fault::new("outcome_unknown", "Verify the saved state on the target")
}

fn scope(ctx: &Context<'_>, mut input: Value) -> Outcome<Value> {
    let fields = input.as_object_mut().ok_or_else(invalid)?;
    if !matches!(ctx.scope.app.as_str(), "codex" | "agy")
        || fields.remove("app") != Some(json!(ctx.scope.app))
        || fields.remove("instance").unwrap_or(json!("default")) != ctx.scope.instance
        || ctx.action.id != "providers.start" && ctx.scope.instance != "default"
    {
        return Err(invalid());
    }
    Ok(input)
}

fn routing_action(id: &str) -> bool {
    matches!(
        id,
        "providers.configure"
            | REAPPROVE
            | "providers.disable"
            | "providers.caller"
            | "providers.revoke"
    )
}

#[async_trait]
impl Module for Providers {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let input = scope(ctx, input)?;
        let generation = ctx.app.core.generation().await;
        match ctx.action.id {
            "providers.directory" | "providers.revisions" | "providers.models" => {
                catalog::read(ctx, input, generation).await
            }
            _ => routing::read(ctx, input, generation).await,
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let input = scope(ctx, input)?;
        let generation = ctx.app.core.generation().await;
        if ctx.action.id == "providers.start" {
            return launch::preview(ctx, input, generation).await;
        }
        let (review, preview) = if routing_action(ctx.action.id) {
            routing::preview(ctx, input, generation).await?
        } else {
            catalog::preview(ctx, input, generation).await?
        };
        Ok(Plan::new(
            review,
            json!({"generation":generation,"preview":preview}),
        ))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let input = scope(ctx, input)?;
        if ctx.action.id == "providers.start" {
            return launch::apply(ctx, input, plan).await;
        }
        let guard = decode(plan.guard)?;
        if routing_action(ctx.action.id) {
            routing::apply(ctx, input, guard).await
        } else {
            catalog::apply(ctx, input, guard).await
        }
    }
}

#[cfg(test)]
mod tests;
