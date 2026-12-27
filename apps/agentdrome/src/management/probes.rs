//! Manual admission and recurring consent deliberately use different grants.
//! Reading a schedule does not resolve a native binary or query a provider.
use super::{contract::*, denied, invalid, schedule::Lease};
use crate::probes::{self, Arm, Kind};
use agentdrome_contracts::{Invoke, Outcome};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;

pub struct Probes;
static ACTIONS: &[Action] = &[
    Action::new(
        "probes.status",
        "查看探测计划与结果",
        "probes.read",
        Risk::Read,
    ),
    Action::new(
        "probes.window",
        "检查最近的配额窗口",
        "probes.check",
        Risk::Read,
    ),
    Action::new(
        "probes.inspect",
        "判读已有指纹报告",
        "probes.check",
        Risk::Read,
    ),
    Action::new(
        "probes.arm",
        "授权定时模型请求",
        "probes.arm",
        Risk::Privileged,
    ),
    Action::new(
        "probes.run",
        "使用当前授权检查一次",
        "probes.run",
        Risk::Privileged,
    ),
    Action::new("probes.disarm", "停止后续探测", "probes.stop", Risk::Change),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    config: Arm,
    paid: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    kind: Kind,
    paid: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    kind: Kind,
}

async fn dispatch(ctx: &Context<'_>, input: Value, guard: Option<&Value>) -> Outcome<Value> {
    let app = ctx.app;
    match ctx.action.id {
        "probes.arm" => {
            let Start { config, paid } = decode(input)?;
            if !paid {
                return Err(denied());
            }
            app.probes
                .managed_arm(app, config, guard, |revision| Lease::issue(ctx, revision))
                .await
        }
        "probes.run" => {
            let Run { kind, paid } = decode(input)?;
            if !paid {
                return Err(denied());
            }
            app.probes
                .managed_run(app, kind, guard, || ctx.check())
                .await
        }
        "probes.disarm" => {
            let Stop { kind } = decode(input)?;
            app.probes
                .managed_disarm(app, kind, guard, || ctx.check())
                .await
        }
        _ => Err(invalid()),
    }
}

#[async_trait]
impl Module for Probes {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }
    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        if ctx.action.id == "probes.inspect" {
            // The bundled reader accepts evidence only. It has no execution,
            // path, network or callback surface and returns a fixed projection.
            if !input["report"].is_object() || input.to_string().len() > 256 * 1024 {
                return Err(invalid());
            }
            let core = &ctx.app.core;
            let request = Invoke::new("lmfpd.inspect", input).app("codex");
            let result = core
                .builtin_query(&request, "lmfpd", core.generation().await)
                .await
                .map_err(|_| invalid())?;
            if result["network"] != false {
                return Err(invalid());
            }
            return Ok(result);
        }
        empty(&input)?;
        match ctx.action.id {
            "probes.status" => probes::status(ctx.app.core.store()),
            "probes.window" => ctx.app.probes.window(ctx.app).await,
            _ => Err(invalid()),
        }
    }
    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let guard = dispatch(ctx, input, None).await?;
        let mut review = guard.clone();
        review["impact"] = Value::from(match ctx.action.id {
            "probes.arm" => {
                "目标的默认 Codex 订阅将定期联网并可能产生费用。按 UTC 日预扣，失败或中断不退回。额度仅在本机执行，不约束上游账单。"
            }
            "probes.run" if guard["model_requests"] == true => {
                "使用已授权计划的额度，最多启动一次联网模型请求。提交后不能撤回，失败不重发。"
            }
            "probes.run" => "当前不满足执行条件。本次只记录检查结果，不发出模型请求。",
            _ => "停止后续调度，已发出的请求继续完成，保留预扣与窗口记录。",
        });
        review["recovery"] =
            Value::from("可在探测记录中核对结果。停止计划后需要重新确认才能再次启用。");
        Ok(Plan::new(review, guard))
    }
    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        dispatch(ctx, input, Some(&plan.guard)).await
    }
}
