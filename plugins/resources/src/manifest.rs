use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::{Value, json};

fn schema(required: &[&str], fields: Value) -> Value {
    json!({"type":"object","required":required,"properties":fields,"additionalProperties":false})
}

pub(crate) fn resources() -> Manifest {
    let id = json!({"type":"string","title":"资源 ID","minLength":1,"maxLength":64,
        "description":"小写英文字母、数字及中间的单个短横线。技能名称须与 ID 一致。"});
    let version = json!({"type":"string","title":"版本","minLength":5,"maxLength":64,
        "description":"使用 1.0.0 这样的版本号。更新时须提高版本。"});
    let revision = json!({"type":"integer","title":"目录修订号","minimum":0,
        "description":"新建时填 0，修改时使用 resources.list 显示的修订号。"});
    let kind = json!({"type":"string","title":"资源种类","enum":["skill","prompt"]});
    let digest = json!({"type":"string","minLength":64,"maxLength":64,"pattern":"^[0-9a-f]{64}$"});
    let mut install = json!({"id":id,"kind":kind,"version":version,"revision":revision});
    let mut save = install.clone();
    install["source"] = json!({"type":"string","title":"来源目录名","default":"local","minLength":1,"maxLength":64});
    install["sha256"] = digest.clone();
    install["sha256"]["title"] = json!("已独立核实的来源文件 SHA-256（非 local 必填）");
    save["content"] = json!({"type":"string","title":"Markdown 正文","format":"multiline",
        "minLength":1,"maxLength":32768,"description":"最多 32 KiB。仅放入可交给客户端使用的内容，勿包含密钥。"});
    let change =
        json!({"id":id,"revision":revision,"enabled":{"type":"boolean","title":"在当前应用启用"}});
    let mut apply = change.clone();
    apply["expect"] = digest.clone();
    apply["expect"]["title"] = json!("预先核对的计划摘要（组合操作使用）");
    let selected = schema(&["id", "revision"], json!({"id":id,"revision":revision}));
    let mut manifest = Manifest::new(
        "resources",
        "技能与提示词",
        "管理本机 Markdown 模板。先导入目录，再按应用单独启用。",
    )
    .app("codex")
    .app("agy")
    .instance("default")
    .permission("native-config")
    .permission("local-templates");
    for (method, title, description, effect, input) in [
        (
            "list",
            "资源目录",
            "只列出版本、来源、当前应用的状态和可回退凭据。",
            Effect::Read,
            schema(&[], json!({})),
        ),
        (
            "get",
            "查看模板",
            "仅返回本机目录内选中的模板，不读取用户自己的提示词段落。",
            Effect::Read,
            schema(&["id"], json!({"id":id})),
        ),
        (
            "check",
            "检查来源版本",
            "核对已暂存的本机来源，省略版本时检查当前版本。不会联网。",
            Effect::Read,
            schema(&["id"], json!({"id":id,"version":version})),
        ),
        (
            "save",
            "编辑模板",
            "预览正文差异并保存到共享目录。已启用的副本要逐个应用更新。",
            Effect::Write,
            schema(&["id", "kind", "revision", "version", "content"], save),
        ),
        (
            "install",
            "导入本机资源",
            "从私有导入目录读取并预览单一 Markdown 文件。不会下载或运行脚本。",
            Effect::Write,
            schema(&["id", "kind", "revision", "version", "source"], install),
        ),
        (
            "plan",
            "检查启用或禁用计划",
            "只读核对本机资源、文件差异和回退范围。",
            Effect::Read,
            schema(&["id", "revision", "enabled"], change),
        ),
        (
            "set",
            "启用、更新或禁用",
            "只改变当前应用的受管内容。取消勾选将停用此资源。",
            Effect::Write,
            schema(&["id", "revision", "enabled"], apply),
        ),
        (
            "rollback",
            "回退一次发布",
            "恢复当前应用上一次发布前的内容或禁用状态。凭据只能使用一次。",
            Effect::Write,
            schema(&["id", "receipt"], json!({"id":id,"receipt":digest})),
        ),
        (
            "detach",
            "解除托管并保留文件",
            "只移除当前应用的托管和回退记录。文件保持原样，客户端仍可能读取它。",
            Effect::Write,
            selected.clone(),
        ),
        (
            "remove",
            "卸载本机资源",
            "所有应用都停用或解除托管后，删除共享目录条目及回退记录，保留来源文件。",
            Effect::Write,
            selected,
        ),
        (
            "recover",
            "核对未完成的发布",
            "先检查目标实际内容，确认后完成或撤销中断的目录登记。",
            Effect::Write,
            schema(
                &[],
                json!({"keep_files":{"type":"boolean","title":"保留所有文件，放弃该项托管与回退记录"}}),
            ),
        ),
    ] {
        manifest = manifest.capability(
            Capability::new(format!("resources.{method}"), title, effect)
                .visibility(Visibility::Local)
                .resource("resources")
                .description(description)
                .input(input)
                .output(json!({"type":"object","required":["status"]})),
        );
    }
    manifest
}
