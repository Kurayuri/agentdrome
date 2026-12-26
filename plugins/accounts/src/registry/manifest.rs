use agentdrome_native_spec::{apps, form_apps};
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::json;

pub fn manifest() -> Manifest {
    use Effect::*;
    let id = json!({"type":"object","required":["id"],"properties":{"id":{"type":"string"}}});
    let edit = json!({"type":"object","required":["name","app","kind","custody"],"additionalProperties":false,
    "x-native-apps":form_apps(),"properties":{
        "id":{"type":"string","description":"编辑时填写现有账号 ID"},
        "if_revision":{"type":"integer","minimum":1,"description":"仅在账号修订号仍一致时保存"},
        "name":{"type":"string","minLength":1,"maxLength":256,"description":"新名称最多 128 字节，可保留较长的旧名称"},
        "group":{"type":"string","maxLength":64,"description":"选填。留空清除分组。"},
        "tags":{"type":"array","items":{"type":"string","minLength":1,"maxLength":64},
            "maxItems":32,"description":"选填。公开标签，使用逗号或换行分隔。"},
        "app":{"type":"string","enum":apps()},
        "kind":{"type":"string","enum":["native","api_key"]},
        "custody":{"type":"string","enum":["local","hub"]},
        "api_key":{"type":"string","writeOnly":true,"format":"password","description":"编辑时留空以保留原密钥"},
        "nodes":{"type":"array","items":{"type":"string"},"maxItems":128}
    }});
    Manifest::new("accounts", "账号管理", "本机身份、中心托管和节点授权")
        .requires("provider.references")
        .requires("provider.list")
        .permission("vault")
        .capability(
            Capability::new("account.topology", "托管账号与设备", Read)
                .visibility(Visibility::Local)
                .input(json!({"type":"object","x-host-roles":["hub"],"additionalProperties":false,"properties":{}}))
                .output(json!({"type":"object","required":["accounts","expired","expiring","at"]})),
        )
        .capability(
            Capability::new("account.assign", "批量调整节点授权", Write)
                .visibility(Visibility::Local)
                .resource("accounts")
                .description("仅调整中心的本机授权，新请求立即检查。离线设备不排队执行控制命令。")
                .input(super::assignment::schema()),
        )
        .capability(
            Capability::new("assignment.history", "节点授权审计", Read)
                .visibility(Visibility::Local)
                .input(
                    json!({"type":"object","x-host-roles":["hub"],"additionalProperties":false,"properties":{
                "account_id":{"type":"string"},"node":{"type":"string"},
                "limit":{"type":"integer","minimum":1,"maximum":200},
                "before":{"type":"integer","minimum":1}}}),
                ),
        )
        .capability(Capability::new("account.snapshot", "迁出本机账号公开信息", Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "limit":{"type":"integer","minimum":1,"maximum":100},"cursor":{"type":["string","null"]}}})))
        .capability(Capability::new("account.restore", "恢复待授权账号", Write)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","additionalProperties":false,"required":["page"],"properties":{"page":{"type":"object"}}})))
        .capability(
            Capability::new("account.import", "接收待授权账号", Write)
                .visibility(Visibility::Private),
        )
        .capability(
            Capability::new("account.list", "账号列表", Read)
                .presentation("table")
                .input(
                    json!({"type":"object","additionalProperties":false,"properties":{
                "group":{"type":"string","maxLength":64},"tag":{"type":"string","maxLength":64},
                "query":{"type":"string","maxLength":256}}}),
                ),
        )
        .capability(Capability::new("account.get", "账号详情", Read).input(id.clone()))
        .capability(
            Capability::new("account.resolve", "获取本次调用授权", Read)
                .input(id.clone())
                .visibility(Visibility::Private),
        )
        .capability(
            Capability::new("account.save", "保存账号", Write)
                .input(edit)
                .visibility(Visibility::Local)
                .resource("accounts"),
        )
        .capability(
            Capability::new("account.remove", "删除账号", Write)
                .input(id)
                .visibility(Visibility::Local)
                .resource("accounts"),
        )
}
