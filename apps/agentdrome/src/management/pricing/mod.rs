//! Every control below constructs an operation from a closed schema. Prices
//! and directory state are global, while a history correction is explicitly
//! scoped to one application and one page on the current target.
mod directory;
mod engine;
mod history;
mod imports;
mod market;

use super::{catalog, contract::*, denied, invalid, plugins, storage};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome};
use async_trait::async_trait;
use engine::Task;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub struct Pricing;

static ACTIONS: &[Action] = &[
    Action::new("pricing.view", "核对计价实现", "pricing.read", Risk::Read),
    Action::new(
        "pricing.rates",
        "查看生效手工费率",
        "pricing.read",
        Risk::Read,
    ),
    Action::new(
        "pricing.catalog",
        "核对目录、规则和覆盖",
        "pricing.read",
        Risk::Read,
    ),
    Action::new(
        "pricing.quote",
        "按生效费率试算",
        "pricing.compare",
        Risk::Read,
    ),
    Action::new(
        "pricing.compare",
        "按指定目录试算",
        "pricing.compare",
        Risk::Read,
    ),
    Action::new(
        "pricing.save",
        "保存手工费率",
        "pricing.edit",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.unoverride",
        "取消指定费率覆盖",
        "pricing.edit",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.copy",
        "从当前费率表合并覆盖",
        "pricing.edit",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.configure",
        "调整模型规则与倍率",
        "pricing.rules",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.refresh",
        "联网刷新候选目录",
        "pricing.network",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.update",
        "切换计价目录",
        "pricing.directory",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.files",
        "核对本人暂存的账本",
        "pricing.import",
        Risk::SensitiveRead,
    ),
    Action::new(
        "pricing.upload",
        "暂存旧账本副本",
        "pricing.import",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.discard",
        "删除本人暂存的账本",
        "pricing.import",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.import",
        "合并旧账本的计量记录",
        "pricing.import",
        Risk::Privileged,
    ),
    Action::new(
        "pricing.reprice",
        "补齐历史明细的未知金额",
        "pricing.reprice",
        Risk::Privileged,
    )
    .scoped(),
];

fn safe(error: Fault) -> Fault {
    match error.code.as_str() {
        "conflict" => changed(),
        "forbidden" => denied(),
        "unavailable" => Fault::new("unavailable", "请核对指定实现、能力绑定和插件依赖。"),
        "outcome_unknown" => Fault::new("outcome_unknown", "请回读目标数据后再决定是否重试。"),
        "reauthentication_required" => Fault::new("reauthentication_required", "请再次验证身份。"),
        _ => Fault::new("invalid_request", "无法核实计价输入、绑定或历史记录。"),
    }
}

fn fields(value: &Value, keys: &[&str]) -> Value {
    let mut subset = json!({});
    for &key in keys {
        if let Some(field) = value.get(key) {
            subset[key] = field.clone();
        }
    }
    subset
}

pub(super) fn upload_chunk(
    ctx: &Context<'_>,
    id: Uuid,
    offset: u64,
    data: String,
) -> Outcome<Value> {
    if ctx.action.id != "pricing.upload" || ctx.scope != &Scope::default() {
        return Err(denied());
    }
    ctx.check()?;
    ctx.app
        .management
        .pricing_uploads
        .write_chunk(ctx, id, offset, data)
}

#[async_trait]
impl Module for Pricing {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        match ctx.action.id {
            "pricing.view" => {
                empty(&input)?;
                engine::view(ctx).await
            }
            "pricing.files" => {
                empty(&input)?;
                Ok(json!({"files":ctx.app.management.pricing_uploads.list(ctx)?}))
            }
            _ => {
                let task = Task::build(ctx, input).await?;
                let output = task.execute(ctx, None).await?;
                task.project(&output)
            }
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        if imports::handles(ctx.action.id) {
            return imports::preview(ctx, input).await;
        }
        ctx.check()?;
        let task = Task::build(ctx, input).await?;
        let draft = task.execute(ctx, None).await?;
        if ctx.action.id == "pricing.refresh" && draft["network"] != true {
            return Err(denied());
        }
        let review = task.project(&draft)?;
        ctx.check()?;
        Ok(Plan::new(review, draft))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        if imports::handles(ctx.action.id) {
            return imports::apply(ctx, input, plan).await;
        }
        let task = Task::build(ctx, input).await?;
        if task.project(&plan.guard)? != plan.review {
            return Err(changed());
        }
        let result = task.execute(ctx, Some(&plan.guard)).await?;
        task.project(&result).map_err(|e| {
            if e.code == "unavailable" {
                e
            } else {
                Fault::new("outcome_unknown", "请回读生效费率与目录。")
            }
        })
    }
}
