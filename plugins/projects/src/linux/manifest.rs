use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::{Value, json};

fn fields(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

pub fn manifest() -> Manifest {
    use Effect::{Read, Write};
    let mut manifest = Manifest::new(
        "projects",
        "项目组合",
        "本机按工作区组织已登记的配置。逐项核对共享范围，不启动客户端。",
    )
    .app("codex")
    .app("agy")
    .instance("default")
    .permission("workspace-metadata");
    for name in [
        "provider.get",
        "provider.selection",
        "instance.list",
        "mcp.list",
        "mcp.plan",
        "mcp.sync",
        "mcp.rollback",
        "resources.list",
        "resources.plan",
        "resources.set",
        "resources.rollback",
    ] {
        manifest = manifest.requires(name);
    }
    let id = json!({"type":"string","minLength":1,"maxLength":96});
    let kind = json!({"enum":["provider","instance","mcp","skill","prompt"]});
    let writable = json!({"enum":["mcp","skill","prompt"]});
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let revision = json!({"type":"integer","minimum":0,"maximum":9007199254740991_i64});
    let workspace = json!({"type":"string","minLength":1,"maxLength":4096,"description":"本机项目绝对路径。省略表示本应用的全局组合。"});
    let shareable = json!({"enum":["provider","mcp","skill","prompt"]});
    let key = fields(json!({"kind":shareable,"id":id}), &["kind", "id"]);
    let item = fields(
        json!({"kind":kind,"id":id,"revision":{"type":"integer","minimum":1},
        "enabled":{"type":"boolean"}}),
        &["kind", "id", "revision"],
    );
    let base = json!({"workspace":workspace,"if_revision":revision,"if_global_revision":revision});
    let mut save = base.clone();
    save["inherit"] = json!({"type":"boolean"});
    save["items"] = json!({"type":"array","maxItems":32,"items":item});
    let mut import = base.clone();
    let public = fields(
        json!({
            "kind":shareable,"id":id,"revision":{"type":"integer","minimum":1},
            "enabled":{"type":"boolean"},"version":{"type":"string","maxLength":64},
            "sha256":hash,"digest":hash
        }),
        &["kind", "id"],
    );
    import["bundle"] = fields(
        json!({
            "format":{"const":"agentdrome-project-v1"},"app":{"enum":["codex","agy"]},
            "items":{"type":"array","minItems":1,"maxItems":32,"items":public}
        }),
        &["format", "app", "items"],
    );
    import["bindings"] = json!({"type":"array","maxItems":32,"items":fields(
        json!({"kind":{"enum":["provider","mcp"]},"id":id,"target_id":id,"revision":{"type":"integer","minimum":1}}),
        &["kind","id","target_id","revision"])});
    for (name, title, effect, input, description) in [
        (
            "list",
            "项目组合",
            Read,
            fields(json!({}), &[]),
            "查看本机意图和修订，不检查客户端文件。",
        ),
        (
            "save",
            "保存项目组合",
            Write,
            fields(save, &["if_revision", "items"]),
            "仅保存引用。修改工作区时同时提供全局修订，创建时原修订为 0。",
        ),
        (
            "remove",
            "删除项目组合",
            Write,
            fields(base, &["if_revision"]),
            "仅删除组合。保留客户端配置、工作区和逐项回退记录。",
        ),
        (
            "plan",
            "核对项目组合",
            Read,
            fields(json!({"workspace":workspace}), &[]),
            "查看继承来源、作用范围、冲突与单项核对入口。",
        ),
        (
            "apply",
            "应用一个项目条目",
            Write,
            fields(
                json!({"workspace":workspace,"kind":writable,"id":id,
            "expect":hash,"review":hash}),
                &["kind", "id", "expect", "review"],
            ),
            "核对项目 expect 和独立原生计划的 expect（填入 review）。变更影响本机其他工作区。",
        ),
        (
            "history",
            "项目操作记录",
            Read,
            fields(json!({}), &[]),
            "仅展示本应用最近的逐项变更。",
        ),
        (
            "rollback",
            "回退一个项目条目",
            Write,
            fields(json!({"receipt":id}), &["receipt"]),
            "使用项目回执恢复上次生效的本机配置。不会改动项目意图。",
        ),
        (
            "review",
            "关闭未知结果",
            Write,
            fields(
                json!({"receipt":id,"reviewed":{"const":true}}),
                &["receipt", "reviewed"],
            ),
            "先独立核对本机状态和原生回执。仅关闭未知记录，不重试或撤销。",
        ),
        (
            "export",
            "导出选中引用",
            Read,
            fields(
                json!({"workspace":workspace,"include":{"type":"array","items":key,
            "minItems":1,"maxItems":32,"uniqueItems":true}}),
                &["include"],
            ),
            "仅传所选公开引用，不含项目路径、实例、登录和授权。",
        ),
        (
            "import",
            "接收项目引用",
            Write,
            fields(import, &["if_revision", "bundle"]),
            "供应商和 MCP 需逐一指定本机对应项。仅合并引用，不启用服务。",
        ),
    ] {
        manifest = manifest.capability(
            Capability::new(format!("projects.{name}"), title, effect)
                .visibility(Visibility::Local)
                .resource("projects")
                .description(description)
                .input(input),
        );
    }
    manifest
}
