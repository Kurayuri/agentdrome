use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::{Value, json};

fn fields(required: &[&str], properties: Value) -> Value {
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties})
}

pub fn manifest() -> Manifest {
    let id = json!({"type":"string","title":"服务器 ID（小写字母开头）","pattern":"^[a-z][a-z0-9_-]{0,39}$"});
    let revision = json!({"type":"integer","title":"当前目录版本","minimum":1,"maximum":9_007_199_254_740_991u64});
    let pin = fields(&["id", "revision"], json!({"id":id,"revision":revision}));
    let reference = json!({"type":"string","pattern":"^MCP_[A-Z][A-Z0-9_]{0,58}$",
        "title":"本机环境变量名（MCP_ 开头）"});
    let mut bearer = reference.clone();
    bearer["title"] = json!("Codex HTTP 令牌环境变量名（MCP_ 开头，禁止填入密钥）");
    let save = fields(
        &["id", "revision", "transport"],
        json!({
            "id":id,
            "revision":{"type":"integer","title":"当前目录版本（新建填 0）","default":0,"minimum":0,
                "maximum":9_007_199_254_740_991u64},
            "transport":{"type":"string","title":"传输方式","enum":["stdio","http"]},
            "command":{"type":"string","title":"标准输入输出程序名（如 mcp-docs，无路径或参数）",
                "pattern":"^mcp-[a-z][a-z0-9_-]{0,39}$"},
            "url":{"type":"string","title":"HTTP 地址（HTTPS 或本机回环，禁止凭据和查询参数）",
                "minLength":1,"maxLength":320},
            "bearer_token_env_var":bearer,
            "env_vars":{"type":"array","title":"Codex 程序继承的 MCP_ 变量名（逗号分隔，禁止填入值）",
                "maxItems":8,"uniqueItems":true,"items":reference},
        }),
    );
    let plan = fields(
        &["id", "revision", "action"],
        json!({
            "id":id,"revision":revision,
            "action":{"type":"string","title":"操作","enum":["enable","disable","remove","detach"]}
        }),
    );
    let mut sync = plan.clone();
    sync["properties"]["expect"] =
        json!({"type":"string","title":"已有预演标识（可选）","pattern":"^[a-f0-9]{64}$"});
    let local = |id, title, effect, description, input| {
        Capability::new(id, title, effect)
            .visibility(Visibility::Local)
            .resource("mcp")
            .description(description)
            .input(input)
    };
    Manifest::new(
        "mcp",
        "本机 MCP 服务器",
        "Codex 和 AGY 共享本机目录。按应用核对默认配置，每次只更改一项。",
    )
    .app("codex")
    .app("agy")
    .instance("default")
    .capability(local(
        "mcp.list",
        "MCP 目录",
        Effect::Read,
        "列出本机目录和所选应用的同步状态。",
        fields(&[], json!({})),
    ))
    .capability(local(
        "mcp.save",
        "登记或编辑 MCP 服务器",
        Effect::Write,
        "仅更新目录。环境引用只适用于 Codex，实际值由原生客户端读取。",
        save,
    ))
    .capability(local(
        "mcp.remove",
        "移除目录登记",
        Effect::Write,
        "先在各目标移除受管项。删除登记会同时丢弃它的回滚收据。",
        pin.clone(),
    ))
    .capability(local(
        "mcp.check",
        "检查 MCP 可用性",
        Effect::Read,
        "仅核对本机程序或地址格式及适配支持，不联网、不启动程序、不读取环境变量值。",
        pin,
    ))
    .capability(local(
        "mcp.status",
        "核对 MCP 受管项",
        Effect::Read,
        "核对所选应用的默认配置，查看冲突及上次变更的回滚收据。",
        fields(&["id"], json!({"id":id})),
    ))
    .capability(local(
        "mcp.plan",
        "预演 MCP 同步",
        Effect::Read,
        "查看单项差异、冲突和预演标识，不会修改配置。",
        plan,
    ))
    .capability(local(
        "mcp.sync",
        "同步 MCP 到原生客户端",
        Effect::Write,
        "启用后客户端可能自动执行程序、连接服务器或转发环境变量。detach 仅解除托管并丢弃收据，不会删除或停用原生配置。",
        sync,
    ))
    .capability(local(
        "mcp.rollback",
        "回滚一项 MCP 配置",
        Effect::Write,
        "仅撤销所选应用本项的最后一次变更。恢复启用可能让客户端自动执行程序或连接服务器。",
        fields(
            &["id", "receipt"],
            json!({"id":id,"receipt":{"type":"string",
                "title":"该项上次变更的收据","pattern":"^[a-f0-9]{64}$"}}),
        ),
    ))
}
