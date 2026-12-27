//! Local lifecycle approvals and the hub's one-at-a-time release coordinator.
//! The parent receives typed actions, never a path, executable or private key.
mod wave;
pub(super) use wave::cancellation;

use super::{
    contract::{Action, Context, Module, Plan, Risk, changed, decode, empty},
    denied, invalid,
};
use crate::supervisor::updates::{self, Change};
use agentdrome_contracts::{Outcome, Role};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct Updates;

const ACTIONS: &[Action] = &[
    Action::new(
        "updates.status",
        "查看版本与恢复记录",
        "updates.read",
        Risk::Read,
    ),
    Action::new(
        "updates.archive",
        "备份、核验或隔离恢复",
        "updates.recover",
        Risk::Privileged,
    ),
    Action::new(
        "updates.local",
        "切换本机版本",
        "updates.local",
        Risk::Privileged,
    )
    .local(),
    Action::new(
        "updates.fleet",
        "核对分批升级状态",
        "updates.fleet",
        Risk::Read,
    )
    .local(),
    Action::new(
        "updates.wave",
        "核准一台节点的版本变更",
        "updates.wave",
        Risk::Privileged,
    )
    .local(),
    // Only the authenticated hub coordinator may issue this preview.
    Action::new(
        "updates.target",
        "接收中心核准的版本",
        "updates.install",
        Risk::Privileged,
    ),
];

fn change(ctx: &Context<'_>, input: Value) -> Outcome<Change> {
    let change: Change = decode(input)?;
    let role = ctx.app.core.node.role;
    let local = ctx.actor.local_to(ctx.app) && ctx.source.is_none();
    match ctx.action.id {
        "updates.archive" if !change.switch() => {}
        "updates.local"
            if local
                && change.switch()
                && (role != Role::Node
                    || crate::supervisor::maintenance()
                        && matches!(change, Change::Rollback {})) => {}
        "updates.target" if !local && role == Role::Node && change.switch() => {}
        _ => return Err(denied()),
    }
    Ok(change)
}

fn review(plan: &updates::Plan) -> Value {
    let (action, impact, recovery) = match plan.change {
        Change::Switch { .. } => (
            "切换版本",
            "停止业务，创建并核验加密备份，在隔离副本试启动后切换。",
            "健康检查失败时自动回退。保留原始数据，回退也会另做备份。",
        ),
        Change::Rollback {} => (
            "回退版本",
            "停止业务，在最新数据副本上试启动上一版本，成功后切换。",
            if plan.maintenance {
                "保留增量并创建加密备份。回退失败或中断时保持维护模式，业务仍然停机。"
            } else {
                "保留增量并创建加密备份。旧版本不兼容时继续运行当前版本。"
            },
        ),
        Change::Backup {} => (
            "创建加密备份",
            "业务暂停，生成加密冷备份和独立密钥并核对摘要。",
            "完成后恢复当前版本。可另行核验或隔离恢复。",
        ),
        Change::Verify { .. } => (
            "核验备份",
            "业务暂停，验证归档认证和完整性。",
            "完成后恢复当前版本，现有数据保留。",
        ),
        Change::Restore { .. } => (
            "隔离恢复",
            "业务暂停，恢复到新建的独立目录，清除副本中的浏览器授权和委托。",
            "保留原目录和新增数据，原版本继续使用原目录。",
        ),
    };
    let mut result = json!({
        "action":action, "target":plan.node, "before":plan.from.version,
        "after":plan.to.version, "version":plan.to.id, "sha256":plan.to.sha256,
        "source": format!("Ed25519 · {}",plan.key_id),
        "protocol":format!("{} · 管理协议 {} · 数据格式 {} · 已核验",plan.to.platform,plan.to.manager,plan.to.data),
        "size":format!("需要 {}，可用 {}",plan.required,plan.free),
        "impact":format!("{impact} 连接会中断，恢复后请重新登录并核对操作 ID。"),
        "recovery": recovery,
    });
    if let Some((release, archive)) = &plan.snapshot {
        result["id"] = json!(archive.id);
        result["source_version"] = json!(release.version);
        result["source_snapshot"] = json!(archive.sha256);
        result["source_summary"] = json!(format!(
            "{} 个文件，共 {} 字节",
            archive.files, archive.bytes
        ));
    }
    if plan.maintenance {
        result["warning"] = json!(if plan.change.switch() {
            "维护模式下回退，核验成功后将启动业务。"
        } else {
            "本次操作结束后继续保持维护模式。"
        });
    }
    result
}

#[async_trait]
impl Module for Updates {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        empty(&input)?;
        match ctx.action.id {
            "updates.status" => {
                let mut report = updates::status(ctx.app).await?;
                if !ctx.actor.local_to(ctx.app) {
                    let (_, install) = super::lookup("updates.target")?;
                    report.grant =
                        super::authority::authorize(ctx.app, ctx.actor, install, ctx.scope, false)
                            .ok();
                }
                Ok(json!(report))
            }
            "updates.fleet" => wave::overview(ctx).await,
            _ => Err(invalid()),
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        if ctx.action.id == "updates.wave" {
            return wave::preview(ctx, decode(input)?).await;
        }
        let draft = updates::preview(ctx.app, change(ctx, input)?).await?;
        Ok(Plan::new(review(&draft), json!(draft)))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        if ctx.action.id == "updates.wave" {
            return wave::confirm(ctx, decode(input)?, plan).await;
        }
        let draft: updates::Plan = decode(plan.guard)?;
        if draft.node != ctx.app.core.node.id || draft.change != change(ctx, input)? {
            return Err(changed());
        }
        ctx.check()?;
        updates::apply(ctx.app, ctx.operation, draft).await?;
        // Approval may expire while independently verifying two full
        // distributions. Without a durable success the manager aborts.
        ctx.check()?;
        Ok(json!({"id":ctx.operation,"accepted":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_and_input_are_bounded_by_the_target() {
        for action in ACTIONS {
            if !action.query() {
                assert!(action.verified());
            }
            if !action.local_only {
                assert!(matches!(
                    action.permission,
                    "updates.read" | "updates.install" | "updates.recover"
                ));
            }
        }
        for invalid in [
            json!({"type":"switch","release":"candidate","path":"/elsewhere"}),
            json!({"type":"rollback","version":"3.1.0"}),
            json!({"type":"backup","key":"user-supplied"}),
            json!({"type":"restore","archive":"some/path"}),
            json!({"type":"verify","archive":null}),
            json!({"type":"run","program":"exec"}),
        ] {
            assert!(decode::<Change>(invalid).is_err());
        }
    }
}
