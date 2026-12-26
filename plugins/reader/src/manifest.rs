use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::{Value, json};

fn local(
    id: &str,
    title: &str,
    effect: Effect,
    properties: Value,
    required: &[&str],
    output: &[&str],
) -> Capability {
    Capability::new(id, title, effect)
        .visibility(Visibility::Local)
        .resource("session-library")
        .input(json!({
            "type":"object", "additionalProperties":false,
            "properties":properties, "required":required
        }))
        .output(json!({"type":"object","required":output}))
}

pub fn reader() -> Manifest {
    let id = json!({"type":"string","pattern":"^[ni]-[a-f0-9]{64}$","title":"阅读器条目 ID"});
    let revision = json!({"type":"string","pattern":"^[a-f0-9]{64}$","title":"条目修订"});
    let offset = json!({"type":"integer","minimum":0,"maximum":100000,"default":0});
    let limit = json!({"type":"integer","minimum":1,"maximum":50,"default":20});
    let changes = &[
        "action",
        "id",
        "revision",
        "changed",
        "archived",
        "hidden",
        "native_modified",
    ];
    Manifest::new(
        "reader",
        "Codex 会话阅读器",
        "本机检索并阅读对话。分类和导入副本仅保存在阅读器内。",
    )
    .permission("session-content")
    .app("codex")
    .instance("default")
    .capability(local(
        "sessions.search",
        "搜索会话",
        Effect::Read,
        json!({
            "query":{"type":"string","maxLength":256,"title":"关键词或会话 ID"},
            "scope":{"enum":["all","active","archived","imported","hidden"],"default":"all"},
            "offset":offset, "limit":limit, "scan_offset":offset
        }),
        &[],
        &[
            "items",
            "total",
            "next_offset",
            "next_scan_offset",
            "skipped",
        ],
    ))
    .capability(local(
        "sessions.read",
        "分页阅读对话",
        Effect::Read,
        json!({"id":id,"revision":revision,"offset":offset,"limit":limit}),
        &["id"],
        &["session", "messages", "next_offset"],
    ))
    .capability(local(
        "sessions.export",
        "导出对话文本包",
        Effect::Read,
        json!({"id":id,"revision":revision}),
        &["id"],
        &["bundle"],
    ))
    .capability(local(
        "sessions.import",
        "导入为独立阅读副本",
        Effect::Write,
        json!({"bundle":{"type":"object","required":["format","version","sha256","session"]}}),
        &["bundle"],
        changes,
    ))
    .capability(local(
        "sessions.archive",
        "更改阅读器归档分类",
        Effect::Write,
        json!({"id":id,"revision":revision,"archived":{"type":"boolean"}}),
        &["id", "revision", "archived"],
        changes,
    ))
    .capability(local(
        "sessions.hide",
        "隐藏或恢复导入副本",
        Effect::Write,
        json!({"id":id,"revision":revision,"hidden":{"type":"boolean"}}),
        &["id", "revision", "hidden"],
        changes,
    ))
    .capability(local(
        "sessions.storage",
        "预览会话存储和清理范围",
        Effect::Read,
        json!({}),
        &[],
        &["live", "imported", "candidates", "skipped", "preview_only"],
    ))
}
