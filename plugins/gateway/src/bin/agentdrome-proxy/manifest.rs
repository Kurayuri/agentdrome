use agentdrome_plugin_sdk::{Capability, Effect, Manifest, NavigationEntry, Visibility};
use serde_json::json;

pub(super) fn manifest() -> Manifest {
    let uuid = json!({"type":"string","pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"});
    let weight = json!({"type":"integer","minimum":1,"maximum":1000,"default":1,"title":"权重"});
    let mut m = Manifest::new(
        "proxy",
        "本机代理",
        "显式选择本机代理，不覆盖客户端现有配置。",
    )
    .navigation(NavigationEntry::new("local", "本机代理", "gateway", "network", 10, &["proxy.status"]))
    .app("codex")
    .app("agy")
    .instance("default")
    .requires("provider.get")
    .requires("account.get")
    .requires("routing.select")
    .requires("gateway.filter.request")
    .requires("gateway.filter.privacy")
    .requires("gateway.filter.event")
    .requires("quota.targets")
    .requires("telemetry.quota_status")
    .capability(
        Capability::new("proxy.status", "本机代理状态", Effect::Read)
            .visibility(Visibility::Local)
            .input(json!({"type":"object","additionalProperties":false})),
    )
    .capability(
        Capability::new("proxy.configure", "设置本机代理", Effect::Write)
            .visibility(Visibility::Local)
            .resource("proxy")
            .description("只影响显式代理启动。修改会使旧会话失效。普通启动和中心固定转发不变。")
            .input(json!({"type":"object","additionalProperties":false,"required":["enabled"],
                "properties":{
                  "enabled":{"type":"boolean","title":"启用本机代理"},
                  "provider_id":{"type":"string","title":"本机 API 供应商 ID"},
                  "weight":weight,
                  "alternatives":{"type":"array","title":"备选供应商","maxItems":7,
                    "items":{"type":"object","additionalProperties":false,"required":["provider_id"],
                        "properties":{"provider_id":uuid,"weight":weight}}},
                  "filters":{"type":"array","maxItems":3,"title":"逐项确认原文处理器",
                    "items":{"type":"object","additionalProperties":false,"required":["stage","id"],
                        "properties":{"stage":{"type":"string","enum":["request","privacy","event"]},
                            "id":{"type":"string","pattern":"^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$"}}}},
                  "allow_retry":{"type":"boolean","title":"允许安全重试","default":false}}})),
    )
    .capability(
        Capability::new("proxy.filters", "核对已保存的正文授权", Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","additionalProperties":false})),
    )
    .capability(
        Capability::new("proxy.filter", "管理单阶段正文授权", Effect::Write)
            .visibility(Visibility::Private)
            .resource("proxy")
            .input(json!({"type":"object","additionalProperties":false,
                "required":["stage","id","digest","allow"],
                "properties":{"stage":{"enum":["request","privacy","event"]},
                    "allow":{"type":"boolean"},
                    "id":{"type":"string","pattern":"^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$"},
                    "digest":{"type":"string","pattern":"^[0-9a-f]{64}$"}}})),
    )
    .capability(
        Capability::new("proxy.resolve", "校验本次代理授权", Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","additionalProperties":false,
                "properties":{"generation":uuid,"provider_id":uuid}})),
    )
    .capability(
        Capability::new("proxy.history", "本机路由记录", Effect::Read)
            .visibility(Visibility::Local)
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
                "offset":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0}}})),
    )
    .capability(
        Capability::new("proxy.dispatch", "选择并记录本次路由", Effect::Write)
            .visibility(Visibility::Private)
            .resource("proxy")
            .input(json!({"type":"object","additionalProperties":false,
                "required":["generation","boot","attempt","request_id","session_hash"],
                "properties":{"generation":uuid,"boot":uuid,"attempt":uuid,"request_id":uuid,
                    "session_hash":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                    "authorized":{"type":"array","maxItems":256,
                        "items":{"type":"object","additionalProperties":false,"required":["id","revision"],
                            "properties":{"id":uuid,"revision":{"type":"integer","minimum":1}}}}}})),
    )
    .capability(
        Capability::new("proxy.finish", "记录本次路由结果", Effect::Write)
            .visibility(Visibility::Private)
            .resource("proxy")
            .input(json!({"type":"object","additionalProperties":false,
                "required":["boot","attempt","outcome"],
                "properties":{"boot":uuid,"attempt":uuid,
                    "filter_failure":{"enum":["request","privacy","event",null]},
                    "outcome":{"enum":["unsubmitted","rejected","success","failed","unknown","cancelled","denied"]}}})),
    );
    // Only inspect resolutions. Never ask a sender to make a test request.
    for protocol in ["responses", "chat", "anthropic", "gemini"] {
        m = m.requires(format!("gateway.local.{protocol}"));
    }
    m
}
