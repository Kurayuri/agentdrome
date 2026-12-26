use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::json;
pub fn manifest() -> Manifest {
    use Effect::*;
    let id = json!({"type":"object","required":["id"],"properties":{"id":{"type":"string"}}});
    let input = json!({"type":"object","required":["name","app","account_id","protocol","model"],"additionalProperties":false,
    "properties":{
        "id":{"type":"string"},
        "name":{"type":"string","minLength":1,"maxLength":256},
        "app":{"type":"string","enum":["codex","agy"]},
        "account_id":{"type":"string","minLength":1},
        "protocol":{"type":"string","enum":["native","responses","gemini"]},
        "model":{"type":"string","minLength":1},
        "base_url":{"type":"string","description":"留空使用官方地址，原生账号必须留空"}
    }});
    Manifest::new(
        "providers",
        "供应商目录",
        "在账号、协议和模型间建立明确的绑定",
    )
    .requires("account.import")
    .requires("account.get")
    .capability(
        Capability::new("catalog.import", "迁入供应商元数据", Write)
            .visibility(Visibility::Private),
    )
    .requires("account.resolve")
    .requires("account.list")
    .capability(Capability::new("provider.list", "供应商列表", Read).presentation("table"))
    .capability(Capability::new("provider.get", "供应商详情", Read).input(id.clone()))
    .capability(
        Capability::new("provider.references", "检查账号引用", Read)
            .visibility(Visibility::Private),
    )
    .capability(
        Capability::new("provider.resolve", "取得本次调用所需的授权", Read)
            .input(id.clone())
            .visibility(Visibility::Private),
    )
    .capability(
        Capability::new("provider.offers", "可分配给节点的供应商", Read)
            .visibility(Visibility::Private),
    )
    .capability(
        Capability::new("provider.receive", "同步中心授权", Write).visibility(Visibility::Private),
    )
    .capability(
        Capability::new("provider.save", "保存供应商", Write)
            .input(input)
            .visibility(Visibility::Local)
            .resource("catalog"),
    )
    .capability(
        Capability::new("provider.remove", "删除供应商", Write)
            .input(id)
            .visibility(Visibility::Local)
            .resource("catalog"),
    )
}
