//! WebAuthn confirmation does not itself grant access to dialogue contents.
//! Reading, changing a reader copy, native backup, mapping, restore and an
//! explicit branch launch each have their own target-side admission checks.
mod access;
mod catalog;
mod migration;
mod native;
mod reader;
mod resume;

use super::{authority, contract::*, denied, instances, invalid, storage};
pub use access::Access;
use agentdrome_contracts::{Fault, Outcome};
use async_trait::async_trait;
use serde_json::Value;

pub struct Sessions;

const fn action(
    id: &'static str,
    title: &'static str,
    permission: &'static str,
    risk: Risk,
) -> Action {
    Action::new(id, title, permission, risk).application()
}

static ACTIONS: &[Action] = &[
    action(
        "sessions.open",
        "开启限时阅读",
        "sessions.read",
        Risk::Privileged,
    )
    .one_time(),
    action(
        "sessions.close",
        "撤销本页阅读权",
        "sessions.read",
        Risk::Change,
    ),
    action(
        "sessions.status",
        "核实本页阅读权",
        "sessions.read",
        Risk::Read,
    ),
    action(
        "sessions.search",
        "检索已授权的会话",
        "sessions.read",
        Risk::Read,
    ),
    action("sessions.read", "阅读会话正文", "sessions.read", Risk::Read),
    action(
        "sessions.storage",
        "查看阅读器用量",
        "sessions.read",
        Risk::Read,
    ),
    action(
        "sessions.export",
        "下载会话文本包",
        "sessions.export",
        Risk::Read,
    ),
    action(
        "sessions.import",
        "导入独立阅读副本",
        "sessions.edit",
        Risk::Privileged,
    ),
    action(
        "sessions.archive",
        "修改阅读器归档",
        "sessions.edit",
        Risk::Change,
    ),
    action(
        "sessions.hide",
        "修改导入副本可见性",
        "sessions.edit",
        Risk::Change,
    ),
    action(
        "sessions.index",
        "查看停机索引",
        "sessions.backup",
        Risk::SensitiveRead,
    ),
    action(
        "sessions.loaded",
        "核实原生会话加载状态",
        "sessions.backup",
        Risk::SensitiveRead,
    ),
    action(
        "sessions.history",
        "查看个人迁移记录",
        "sessions.backup",
        Risk::SensitiveRead,
    ),
    action(
        "sessions.backup",
        "备份所选会话及分支",
        "sessions.backup",
        Risk::Privileged,
    ),
    action(
        "sessions.verify",
        "复核会话备份",
        "sessions.backup",
        Risk::SensitiveRead,
    ),
    action(
        "sessions.workspaces",
        "列出可映射工作区",
        "sessions.map",
        Risk::SensitiveRead,
    ),
    action(
        "sessions.map",
        "核准目标映射",
        "sessions.map",
        Risk::Privileged,
    ),
    action(
        "sessions.restore",
        "恢复到隔离副本",
        "sessions.restore",
        Risk::Privileged,
    ),
    Action::new(
        "sessions.resume",
        "从恢复副本启动新分支",
        "sessions.resume",
        Risk::Privileged,
    )
    .scoped(),
];

// The outer scope is the sole source of the client and instance identifiers.
// Inner forms do not accept an override, a target path or a capability name.
fn form(ctx: &Context<'_>, mut input: Value) -> Outcome<Value> {
    if ctx.scope.app != "codex" || input["app"] != "codex" {
        return Err(invalid());
    }
    let fields = input.as_object_mut().ok_or_else(invalid)?;
    fields.remove("app");
    if ctx.action.id == "sessions.resume" {
        if fields
            .remove("instance")
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref()
            != Some(&ctx.scope.instance)
        {
            return Err(invalid());
        }
    } else if ctx.scope.instance != "default" || fields.contains_key("instance") {
        return Err(invalid());
    }
    Ok(input)
}

fn unavailable() -> Fault {
    // Never surface a client diagnostic, a file name, a query or an excerpt.
    Fault::new("session_unavailable", "会话不可用或已变化，请重新核对。")
}

#[async_trait]
impl Module for Sessions {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let input = form(ctx, input)?;
        match ctx.action.id {
            "sessions.status" => access::status(ctx, input).await,
            "sessions.search" | "sessions.read" | "sessions.export" | "sessions.storage" => {
                reader::query(ctx, input).await
            }
            _ => migration::query(ctx, input).await,
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let input = form(ctx, input)?;
        match ctx.action.id {
            "sessions.open" | "sessions.close" => access::preview(ctx, input).await,
            "sessions.import" | "sessions.archive" | "sessions.hide" => {
                reader::preview(ctx, input).await
            }
            "sessions.resume" => resume::preview(ctx, input).await,
            _ => migration::preview(ctx, input).await,
        }
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let input = form(ctx, input)?;
        match ctx.action.id {
            "sessions.open" | "sessions.close" => access::apply(ctx, input, plan).await,
            "sessions.import" | "sessions.archive" | "sessions.hide" => {
                reader::apply(ctx, input, plan).await
            }
            "sessions.resume" => resume::apply(ctx, input, plan).await,
            _ => migration::apply(ctx, input, plan).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::authority::Delegation;

    #[test]
    fn resume_is_instance_specific_but_shared_reader_and_migration_are_not() {
        let target = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        let selected = Scope {
            app: "codex".into(),
            instance: uuid::Uuid::new_v4().to_string(),
        };
        for action in ACTIONS {
            let grant = |suffix: &str| Delegation {
                scopes: [format!("{}{suffix}", action.permission)].into(),
                ..Default::default()
            };
            let resume = action.id == "sessions.resume";
            assert_eq!(action.scoped, resume);
            assert_eq!(action.app_scoped, !resume);
            assert_eq!(grant(":codex:default").permits(action, &target), resume);
            assert_eq!(grant(":codex").permits(action, &target), !resume);
            assert!(!grant(":agy").permits(action, &target));
            assert_eq!(
                grant(&format!(":codex:{}", selected.instance)).permits(action, &selected),
                resume
            );
            assert!(!grant(":codex:default").permits(action, &selected));
        }
    }

    #[test]
    fn reading_is_an_explicit_one_time_grant_separate_from_migration() {
        let get = |id: &str| ACTIONS.iter().find(|item| item.id == id).unwrap();
        let open = get("sessions.open");
        assert!(open.one_time && open.verified() && !open.query());
        assert_eq!(open.permission, "sessions.read");
        assert_eq!(get("sessions.export").permission, "sessions.export");
        assert_eq!(get("sessions.import").permission, "sessions.edit");
        for id in [
            "sessions.backup",
            "sessions.map",
            "sessions.restore",
            "sessions.resume",
        ] {
            let action = get(id);
            assert!(action.verified() && !action.query());
            assert_eq!(action.permission, id);
        }
        for id in [
            "sessions.index",
            "sessions.loaded",
            "sessions.verify",
            "sessions.history",
            "sessions.workspaces",
        ] {
            let action = get(id);
            assert!(action.app_scoped && action.verified() && action.query());
            assert_ne!(action.permission, open.permission);
        }
    }
}
