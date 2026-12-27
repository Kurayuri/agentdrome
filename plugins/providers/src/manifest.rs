use agentdrome_native_spec::{apps, form_apps, protocols};
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::json;
pub fn manifest() -> Manifest {
    use Effect::*;
    let id = json!({"type":"object","required":["id"],"properties":{"id":{"type":"string"}}});
    let input = json!({"type":"object","required":["name","app","account_id","protocol","model"],"additionalProperties":false,
    "x-native-apps":form_apps(),"properties":{
        "id":{"type":"string"},
        "name":{"type":"string","minLength":1,"maxLength":256},
        "app":{"type":"string","enum":apps()},
        "account_id":{"type":"string","minLength":1},
        "protocol":{"type":"string","enum":protocols()},
        "model":{"type":"string","minLength":1},
        "base_url":{"type":"string","description":"留空使用官方地址，原生账号必须留空"},
        "balance_method":{"type":"string","enum":["none","credit_grants","deepseek"],
            "description":"默认关闭。仅当供应商支持对应的只读接口时，选择信用额度或 DeepSeek 兼容余额。"}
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
    .capability(Capability::new("provider.list", "供应商列表", Read).presentation("table")
        .input(json!({"type":"object","additionalProperties":false,"properties":{
            "query":{"type":"string","maxLength":256},"descending":{"type":"boolean"},
            "sort":{"type":"string","enum":["stored","name","app","model","revision"]}}})))
    .capability(local("provider.export","导出公开配置",Read,json!({"type":"object",
        "required":["ids"],"additionalProperties":false,"properties":{"ids":{"type":"array",
        "minItems":1,"maxItems":100,"uniqueItems":true,"items":{"type":"string"}}}})))
    .capability(local("provider.import","批量导入公开配置",Write,json!({"type":"object",
        "required":["schema","records"],"additionalProperties":false,"properties":{
        "schema":{"const":1},"records":{"type":"array","minItems":1,"maxItems":100,
        "items":{"type":"object","required":["name","app","model","protocol","base_url"],
            "additionalProperties":false,"properties":{"name":{"type":"string"},"app":{"type":"string","enum":apps()},
            "model":{"type":"string"},"protocol":{"type":"string","enum":protocols()},"base_url":{"type":"string"}}}}}})))
    .capability(local("provider.copy","复用供应商配置",Write,json!({"type":"object",
        "required":["id","account_id"],"additionalProperties":false,"properties":{
        "id":{"type":"string"},"account_id":{"type":"string"},"name":{"type":"string"},
        "model":{"type":"string"},"base_url":{"type":"string"}}})))
    .capability(local("provider.history","供应商历史版本",Read,json!({"type":"object",
        "additionalProperties":false,"properties":{"id":{"type":"string"},
        "limit":{"type":"integer","minimum":1,"maximum":100}}})))
    .capability(local("provider.revert","恢复供应商历史版本",Write,json!({"type":"object",
        "additionalProperties":false,"required":["id","revision"],"properties":{
        "id":{"type":"string"},"revision":{"type":"integer","minimum":1}}})))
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
        Capability::new("provider.balance", "授权指定版本的供应商余额查询", Read)
            .input(json!({"type":"object","additionalProperties":false,
            "required":["provider_id","provider_revision","account_id","account_revision","balance_method"],
            "properties":{"provider_id":{"type":"string"},"provider_revision":{"type":"integer","minimum":1},
            "account_id":{"type":"string"},"account_revision":{"type":"integer","minimum":1},
            "balance_method":{"type":"string","enum":["credit_grants","deepseek"]}}}))
            .visibility(Visibility::Private),
    )
    .capability(
        Capability::new("provider.discovery", "授权指定版本的模型目录请求", Refresh)
            .input(json!({"type":"object","additionalProperties":false,
            "required":["provider_id","provider_revision","account_id","account_revision"],
            "properties":{"provider_id":{"type":"string"},"provider_revision":{"type":"integer","minimum":1},
            "account_id":{"type":"string"},"account_revision":{"type":"integer","minimum":1}}}))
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

fn local(id: &str, title: &str, effect: Effect, input: serde_json::Value) -> Capability {
    Capability::new(id, title, effect)
        .visibility(Visibility::Local)
        .input(input)
        .resource("catalog")
}
