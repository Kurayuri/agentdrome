//! Closed mapping for the three built-in project adapters. Every route
//! has its own discovery entry and parameter allow-list. Detailed nested
//! schemas, revision rules and file safety checks stay in each adapter.
use super::*;

pub(super) struct Route {
    pub id: &'static str,
    title: &'static str,
    pub plugin: &'static str,
    pub method: &'static str,
    pub keys: &'static [&'static str],
    pub permission: &'static str,
    risk: Risk,
}

impl Route {
    pub fn definition(&self) -> Action {
        action(self.id, self.title, self.permission, self.risk)
    }
}

macro_rules! project {
    ($id:literal, $label:literal, $plugin:literal, $op:literal, $risk:ident, $perm:literal, [$($key:literal),*]) => {
        Route {
            id: concat!("projects.", $id),
            title: $label,
            plugin: $plugin,
            method: concat!($plugin, ".", $op),
            keys: &[$($key),*],
            permission: concat!("projects.", $perm),
            risk: Risk::$risk,
        }
    };
}

#[rustfmt::skip]
pub(super) const ROUTES: &[Route] = &[
    project!("mcp_list", "MCP 目录与状态", "mcp", "list", SensitiveRead, "read", []),
    project!("mcp_status", "核实 MCP 配置", "mcp", "status", SensitiveRead, "read", ["id"]),
    project!("mcp_check", "检查 MCP 可用性", "mcp", "check", SensitiveRead, "read", ["id","revision"]),
    project!("mcp_plan", "核对 MCP 计划", "mcp", "plan", SensitiveRead, "read", ["id","revision","action"]),
    project!("mcp_save", "保存共享 MCP 定义", "mcp", "save", Privileged, "shared", ["id","revision","transport","url","command","env_vars","bearer_token_env_var"]),
    project!("mcp_remove", "移除共享 MCP 定义", "mcp", "remove", Privileged, "shared", ["id","revision"]),
    project!("mcp_sync", "更改客户端 MCP 配置", "mcp", "sync", Privileged, "apply", ["id","revision","action","expect"]),
    project!("mcp_rollback", "回退 MCP 配置", "mcp", "rollback", Privileged, "apply", ["id","receipt"]),

    project!("resources_list", "技能与提示词目录", "resources", "list", SensitiveRead, "read", []),
    project!("resources_check", "检查模板来源", "resources", "check", SensitiveRead, "read", ["id","version"]),
    project!("resources_get", "阅读选中的模板正文", "resources", "get", SensitiveRead, "content", ["id"]),
    project!("resources_plan", "核对模板实际差异", "resources", "plan", SensitiveRead, "content", ["id","revision","enabled"]),
    project!("resources_save", "保存共享模板", "resources", "save", Privileged, "shared", ["id","kind","revision","version","content"]),
    project!("resources_install", "安装本机暂存模板", "resources", "install", Privileged, "shared", ["id","kind","revision","version","source","sha256"]),
    project!("resources_remove", "移除共享模板", "resources", "remove", Privileged, "shared", ["id","revision"]),
    project!("resources_set", "启用或停用模板", "resources", "set", Privileged, "apply", ["id","enabled","revision","expect"]),
    project!("resources_rollback", "回退模板发布", "resources", "rollback", Privileged, "apply", ["id","receipt"]),
    project!("resources_detach", "保留文件并解除托管", "resources", "detach", Privileged, "apply", ["id","revision"]),
    project!("resources_recover", "核实中断的模板发布", "resources", "recover", Privileged, "apply", ["keep_files"]),

    project!("list", "读取项目组合", "projects", "list", SensitiveRead, "read", []),
    project!("history", "项目发布与回退记录", "projects", "history", SensitiveRead, "read", []),
    project!("plan", "核实项目引用", "projects", "plan", SensitiveRead, "read", ["workspace"]),
    project!("export", "导出项目公开引用", "projects", "export", SensitiveRead, "read", ["workspace","include"]),
    project!("save", "保存项目引用", "projects", "save", Privileged, "edit", ["workspace","if_revision","if_global_revision","items","inherit"]),
    project!("remove", "移除项目引用", "projects", "remove", Privileged, "edit", ["workspace","if_revision","if_global_revision"]),
    project!("import", "导入项目引用", "projects", "import", Privileged, "edit", ["workspace","if_revision","if_global_revision","bundle","bindings"]),
    project!("apply", "应用一个项目条目", "projects", "apply", Privileged, "apply", ["workspace","kind","id","expect","review"]),
    project!("rollback", "回退一个项目条目", "projects", "rollback", Privileged, "apply", ["receipt"]),
    project!("review", "复核项目发布结果", "projects", "review", Privileged, "apply", ["receipt","reviewed"]),
];

pub(super) fn resolve(ctx: &Context<'_>) -> Outcome<&'static Route> {
    ROUTES
        .iter()
        .find(|route| route.id == ctx.action.id)
        .ok_or_else(invalid)
}

pub(super) fn authorize(ctx: &Context<'_>, route: &Route, input: &Value) -> Outcome<()> {
    let args = input.as_object().ok_or_else(invalid)?;
    if args.keys().any(|k| !route.keys.contains(&k.as_str())) {
        return Err(invalid());
    }
    if route.permission == "projects.shared" {
        // MCP and template definitions belong to a single shared catalog.
        // An application-only grant cannot edit the other app's definitions.
        let other = Scope {
            app: if ctx.scope.app == "codex" {
                "agy"
            } else {
                "codex"
            }
            .into(),
            instance: "default".into(),
        };
        check(ctx, ctx.action, &other)?;
    }
    if route.plugin == "resources"
        && matches!(
            route.method,
            "resources.set" | "resources.rollback" | "resources.save" | "resources.install"
        )
    {
        let content = ROUTES
            .iter()
            .find(|r| r.id == "projects.resources_get")
            .ok_or_else(invalid)?;
        check(ctx, &content.definition(), ctx.scope)?;
    }
    if route.method == "mcp.save"
        && !ctx.actor.local_to(ctx.app)
        && (args.contains_key("env_vars") || args.contains_key("bearer_token_env_var"))
    {
        // Do not allow a remote caller to pair an arbitrary destination with
        // a credential already present in a client's environment.
        return Err(denied());
    }
    if route.method == "projects.import" && input["bundle"]["app"] != ctx.scope.app {
        return Err(invalid());
    }
    Ok(())
}

fn check(ctx: &Context<'_>, action: &Action, scope: &Scope) -> Outcome<()> {
    if crate::management::authority::authorize(ctx.app, ctx.actor, action, scope, true)?
        != ctx.revision
    {
        return Err(denied());
    }
    Ok(())
}
