//! Service requests use the same target-owned approval, delegation,
//! reauthentication and journal as the other management modules.
use super::{
    contract::{Action, Context, Module, Plan, Risk, changed, empty},
    invalid,
};
use crate::supervisor::{self, Intent};
use agentdrome_contracts::{Fault, Outcome};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct Services;

const ACTIONS: &[Action] = &[
    Action::new("service.status", "查看服务状态", "service.read", Risk::Read),
    Action::new(
        "service.start",
        "提交业务启动申请",
        "service.control",
        Risk::Privileged,
    ),
    Action::new(
        "service.stop",
        "提交业务停止申请",
        "service.control",
        Risk::Privileged,
    ),
    Action::new(
        "service.restart",
        "提交业务重启申请",
        "service.control",
        Risk::Privileged,
    ),
    Action::new(
        "service.install",
        "安装用户服务",
        "service.install",
        Risk::Privileged,
    ),
    Action::new(
        "service.uninstall",
        "卸载用户服务",
        "service.install",
        Risk::Privileged,
    ),
    Action::new(
        "service.enable",
        "启用自动启动",
        "service.install",
        Risk::Privileged,
    ),
    Action::new(
        "service.disable",
        "关闭自动启动",
        "service.install",
        Risk::Privileged,
    ),
    Action::new(
        "service.background",
        "提交后台交接申请",
        "service.install",
        Risk::Privileged,
    ),
];

fn intent(action: &str) -> Outcome<Intent> {
    match action {
        "service.start" => Ok(Intent::Start),
        "service.stop" => Ok(Intent::Stop),
        "service.restart" => Ok(Intent::Restart),
        "service.install" => Ok(Intent::Install),
        "service.enable" => Ok(Intent::Enable),
        "service.disable" => Ok(Intent::Disable),
        "service.uninstall" => Ok(Intent::Uninstall),
        "service.background" => Ok(Intent::Background),
        _ => Err(invalid()),
    }
}

fn effects(intent: Intent) -> (&'static str, &'static str) {
    match intent {
        Intent::Install => (
            "仅安装本机数据目录对应的用户服务，保留当前进程和数据。",
            "关闭自启后可卸载此单元。",
        ),
        Intent::Enable => (
            "用户管理器启动时自动运行。保留业务已停止的选择，不修改系统登录策略。",
            "在本页关闭自动启动。",
        ),
        Intent::Disable => (
            "停止自动启动，正在运行的进程不受影响。",
            "在本页再次启用自动启动。",
        ),
        Intent::Uninstall => (
            "仅移除用户服务单元，保留当前管理进程、运行状态和全部数据。",
            "本次会话结束前可重新安装。",
        ),
        Intent::Background => (
            "前台进程退出，用户服务接管管理器。后台继承用户管理器的环境，前台临时变量不会复制。连接中断后需重新登录。",
            "重新登录后核对管理器来源和业务状态。",
        ),
        Intent::Start => (
            "关闭维护端点，启动本机业务并恢复已配置的计划。",
            "重新连接后可在本页停止业务。",
        ),
        Intent::Stop => (
            "业务进程退出，正在执行的操作可能中断。维护端点保留管理通道。",
            "重新连接后在本页启动业务。",
        ),
        Intent::Restart => (
            "中断当前业务进程，重新启动。等待连接恢复后核对进程。",
            "启动失败时从维护端点核对后重新启动。",
        ),
    }
}

fn unavailable() -> Fault {
    Fault::new("unavailable", "Service operation is unavailable")
}

#[async_trait]
impl Module for Services {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        empty(&input)?;
        if ctx.action.id != "service.status" {
            return Err(invalid());
        }
        Ok(json!(supervisor::inspect().await?))
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        empty(&input)?;
        let action = intent(ctx.action.id)?;
        let state = supervisor::inspect().await?;
        if !state.available.contains(&action) {
            return Err(unavailable());
        }
        let (impact, recovery) = effects(action);
        let view = json!({
            "target":state.unit.name.as_deref().unwrap_or("Agentdrome"),
            "version":state.version,
            "revision":state.revision,
            "source":if state.unit.background { "systemd 用户服务" } else { "前台管理组件" },
            "before":state.process_pid.map(|pid|format!("业务 PID {pid}")).unwrap_or_else(||"维护模式".into()),
            "impact":impact, "recovery":recovery,
        });
        Ok(Plan::new(
            view,
            json!(state.guard().map_err(|_| unavailable())?),
        ))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        empty(&input)?;
        let action = intent(ctx.action.id)?;
        let guard = plan.guard.as_str().ok_or_else(changed)?;
        ctx.check()?;
        supervisor::submit(ctx.operation, action, guard.into()).await?;
        Ok(json!({"id":ctx.operation, "accepted":action.transition()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_only_accepts_named_intents_and_empty_inputs() {
        for action in ACTIONS {
            if !action.query() {
                assert!(action.verified());
                assert!(intent(action.id).is_ok());
            }
        }
        assert!(intent("service.exec").is_err());
        for bad in [
            json!({"unit":"other.service"}),
            json!({"pid":1}),
            json!({"command":"status"}),
        ] {
            assert!(empty(&bad).is_err());
        }
    }
}
