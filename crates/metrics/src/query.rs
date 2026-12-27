//! The read-only reporting vocabulary is shared across independently deployed plugins.
use serde_json::{Value, json};

pub fn query_schema(op: &str) -> Value {
    let mut input = json!({"type":"object","properties":{
        "node":{"type":"string"},"app":{"type":"string"},"model":{"type":"string"},
        "provider":{"type":"string"},"from":{"type":"integer"},"to":{"type":"integer"},
        "account_ref":{"type":"string","title":"节点内账号引用（须同时指定节点和应用）"},
        "account_alias":{"type":"string","title":"跨机账号别名"},
        "account_map":{"type":"array","title":"跨机账号映射","maxItems":256,
            "items":{"type":"object","required":["node","app","account_ref","alias"],
                "additionalProperties":false,"properties":{"node":{"type":"string"},"app":{"type":"string"},
                    "account_ref":{"type":"string"},"alias":{"type":"string"}}}},
        "limit":{"type":"integer","minimum":1,"maximum":500},"offset":{"type":"integer","minimum":0}}});
    let fields = input["properties"].as_object_mut().unwrap();
    if op == "reconcile" {
        fields.retain(|k, _| {
            matches!(
                k.as_str(),
                "node" | "app" | "from" | "to" | "limit" | "offset"
            )
        });
    } else {
        fields.insert("status".into(), json!({"type":"string"}));
        if matches!(op, "quota" | "quota_status") {
            fields.remove("model");
            fields.insert("target_id".into(), json!({"type":"string"}));
        } else {
            for key in ["tier", "effort", "instance", "source"] {
                fields.insert(key.into(), json!({"type":"string"}));
            }
            fields.insert(
                "provider_ref".into(),
                json!({"type":"string","title":"绑定的供应商引用（须同时指定节点和应用）"}),
            );
            fields.insert(
                "unbound_provider".into(),
                json!({"type":"string","title":"未绑定供应商引用的原始供应商标识"}),
            );
            fields.insert("kind".into(),json!({"type":"string","enum":["detail","daily"],"title":"记录类型（省略时包含明细与日汇总）"}));
            fields.insert(
                "channel".into(),
                json!({"type":"string","enum":["sessions","gateway"],"default":"sessions"}),
            );
        }
    }
    input["additionalProperties"] = json!(false);
    input
}
