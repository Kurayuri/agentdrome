use agentdrome_plugin_sdk::{Capability, Effect, Manifest, NavigationEntry, Visibility};
use serde_json::{Value, json};

fn fields(required: &[&str], properties: Value) -> Value {
    json!({"type":"object", "additionalProperties":false, "required":required,
        "properties":properties})
}

pub fn manifest() -> Manifest {
    let caller = json!({"type":"string","title":"调用方 ID","minLength":1,"maxLength":96,
        "pattern":"^[A-Za-z0-9][A-Za-z0-9._-]*$"});
    let revision =
        json!({"type":"integer","minimum":1,"maximum":9_007_199_254_740_991u64,"title":"版本"});
    let model = json!({"type":"string","minLength":1,"maxLength":160});
    let uuid = json!({"type":"string","minLength":36,"maxLength":36});
    let provider = fields(
        &["id", "revision"],
        json!({"id":caller,"revision":revision}),
    );
    let input = fields(
        &[
            "caller",
            "revision",
            "providers",
            "models",
            "concurrency",
            "daily_budget",
        ],
        json!({
            "caller":caller,
            "revision":{"type":"integer","minimum":0,"title":"现有版本（新建填 0）","default":0},
            "providers":{"type":"array","title":"供应商与版本","minItems":1,"maxItems":16,
                "uniqueItems":true,"items":provider},
            "models":{"type":"array","title":"允许的模型 ID","minItems":1,"maxItems":32,
                "uniqueItems":true,"items":model},
            "concurrency":{"type":"integer","minimum":1,"maximum":64,"title":"并发上限"},
            "daily_budget":{"type":"integer","minimum":1,"maximum":1000000,"title":"UTC 每日尝试次数"}
        }),
    );
    let reserve = fields(
        &[
            "caller",
            "revision",
            "attempt",
            "boot",
            "provider_id",
            "provider_revision",
            "model",
            "policy",
        ],
        json!({"caller":caller,"revision":revision,"attempt":uuid,"boot":uuid,
            "provider_id":caller,"provider_revision":revision,"model":model,
            "policy":{"enum":["fixed","ordered","weighted","other"]}}),
    );
    let finish = fields(
        &["attempt", "boot", "outcome"],
        json!({"attempt":uuid,"boot":uuid,
        "outcome":{"enum":["success","rejected","failed","unknown","cancelled"]}}),
    );
    let local = |id, label, effect| {
        Capability::new(id, label, effect)
            .visibility(Visibility::Local)
            .resource("callers")
    };
    let private = |id, label, effect| {
        Capability::new(id, label, effect)
            .visibility(Visibility::Private)
            .resource("callers")
    };
    Manifest::new(
        "callers",
        "本机代理调用方",
        "按应用管理调用方、允许的路由和每日尝试次数。",
    )
    .navigation(NavigationEntry::new(
        "limits",
        "调用方与预算",
        "gateway",
        "key",
        20,
        &["caller.list"],
    ))
    .app("codex")
    .app("agy")
    .instance("default")
    .requires("provider.get")
    .capability(local("caller.list", "本机代理调用方", Effect::Read).input(fields(&[], json!({}))))
    .capability(
        local("caller.save", "保存调用方授权", Effect::Write)
            .description(
                "修改使旧会话失效。每个上游尝试预扣一次，失败和中断不返还。修改不重置当天用量。",
            )
            .input(input),
    )
    .capability(
        local("caller.revoke", "撤销调用方授权", Effect::Write)
            .description("旧会话不能继续发起请求，已获准的请求可能继续计费。当天用量保留。")
            .input(fields(
                &["caller", "revision"],
                json!({"caller":caller,"revision":revision}),
            )),
    )
    .capability(
        local("caller.audit", "调用方路由记录", Effect::Read).input(fields(
            &["caller"],
            json!({"caller":caller,"limit":{"type":"integer","minimum":1,"maximum":100}}),
        )),
    )
    .capability(
        private("caller.check", "核对调用方授权", Effect::Read).input(fields(
            &["caller"],
            json!({"caller":caller,"revision":revision}),
        )),
    )
    .capability(private("caller.reserve", "预留一次路由尝试", Effect::Write).input(reserve))
    .capability(private("caller.finish", "结束一次路由尝试", Effect::Write).input(finish))
}
