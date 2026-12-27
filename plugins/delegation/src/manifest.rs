use crate::demo::{APP, MAX_TTL, MIN_TTL, PROFILE, USAGE};
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, NavigationEntry, Visibility};
use serde_json::{Value, json};

fn fields(properties: Value) -> Value {
    let required: Vec<_> = properties.as_object().unwrap().keys().collect();
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

// The generic console also uses these titles for nested preview fields.
fn output() -> Value {
    let mut properties = json!({
        "audience":{"title":"限定节点"}, "issuer":{"title":"模拟提供方"},
        "subject":{"title":"虚构账号"}, "demo":{"title":"本机演练","const":true},
        "grant":{"title":"公开授权信息","properties":{
            "issuer":{"title":"模拟提供方"}, "audience":{"title":"限定节点"},
            "subject":{"title":"虚构账号"}, "reference":{"title":"授权编号"},
            "issued_at":{"title":"签发时间（Unix 秒）"}
        }},
        "state":{"title":"委托状态"}, "revocation":{"title":"提供方撤销确认"},
        "decision":{"title":"本次核实结果"}, "allowed":{"title":"允许试用"},
        "sample":{"title":"模拟返回"}, "online":{"title":"模拟提供方在线"}
    });
    let current = properties.clone();
    properties["current"] = json!({"title":"操作前","properties":current});
    properties["request"] = json!({"title":"确认内容","properties":{
        "input":{"title":"参数","properties":{"ttl_seconds":{"title":"有效期（秒）"}}}
    }});
    properties["next_revision"] = json!({"title":"确认后的版本"});
    properties["local_stop"] = json!({"title":"本机立即停用"});
    properties["provider_available"] = json!({"title":"可向模拟提供方提交"});
    json!({"type":"object","properties":properties,"required":["demo","audience","revision"]})
}

pub fn manifest() -> Manifest {
    let revision = json!({
        "type":"integer","minimum":0,"maximum":crate::MAX_REVISION,
        "title":"当前版本（首次为 0，之后查询委托状态）","default":0
    });
    let scope = json!({
        "type":"string","enum":[PROFILE,USAGE],"default":PROFILE,
        "title":"演练范围","description":"demo.profile 为虚构资料，demo.usage 为合成用量。"
    });
    let local = |id, title, effect| {
        Capability::new(id, title, effect)
            .visibility(Visibility::Local)
            .resource(APP)
            .output(output())
    };
    Manifest::new(
        APP, "短期委托演练",
        "仅用于本机离线演练。仅有虚构账号，不接触真实登录、用量、网络或模型。",
    )
    .navigation(NavigationEntry::new("demo", "短期委托演练", "identity", "key", 40,
        &["delegation.status", "delegation.issue", "delegation.exercise", "delegation.revoke",
          "delegation.simulate", "delegation.audit"]))
    .app(APP)
    .instance("default")
    .capability(local("delegation.status","演练 · 委托状态",Effect::Read)
        .description("查看版本、授权时段、限定节点及撤销确认情况。")
        .input(fields(json!({}))))
    .capability(local("delegation.issue","演练 · 授权本机",Effect::Write)
        .description("演练账号只授权本机的一项模拟操作。到期不会自动续期。")
        .input(fields(json!({
            "revision":revision,"scope":scope,
            "ttl_seconds":{"type":"integer","minimum":MIN_TTL,"maximum":MAX_TTL,
                "default":300,"title":"有效期（秒）"}
        }))))
    .capability(local("delegation.exercise","演练 · 验证并试用",Effect::Write)
        .description("确认后重新核实范围、节点、期限和提供方状态。写入允许或拒绝记录，只有允许时才展示合成数据。")
        .input(fields(json!({"revision":revision,"scope":scope}))))
    .capability(local("delegation.revoke","演练 · 撤销委托",Effect::Write)
        .description("本机立即停用。离线撤销需在重连后再次明确提交给模拟提供方。")
        .input(fields(json!({"revision":revision}))))
    .capability(local("delegation.simulate","演练 · 模拟提供方变化",Effect::Write)
        .description("模拟断开、重连或由提供方撤销。不会改变真实网络、配对或登录。")
        .input(fields(json!({
            "revision":revision,
            "event":{"type":"string","title":"模拟事件",
                "enum":["disconnect","reconnect","provider_revoke"]}
        }))))
    .capability(local("delegation.audit","演练 · 委托记录",Effect::Read)
        .description("查看最近 100 次已确认的操作，含被拒绝的试用。")
        .input(fields(json!({}))))
}
