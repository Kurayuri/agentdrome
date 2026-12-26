//! An adapter may see raw content. None of its arbitrary JSON can cross
//! into the accounting plugin. Keep this boundary limited to field shapes
//! and identities. The sync plugin validates the actual usage semantics.
use serde_json::Value;
use uuid::Uuid;

fn identifier(value: &Value) -> bool {
    value.as_str().is_some_and(|v| {
        !v.is_empty()
            && v.len() <= 160
            && !v.starts_with("sk-")
            && !(v.len() == 68 && v.starts_with("adp-"))
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:/".contains(&b))
    })
}

fn metadata(value: &Value, route: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    value["account_ref"] == route["account_id"]
        && value["provider_ref"] == route["provider_id"]
        && value["provider_revision"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|revision| route["provider_revision"] == revision)
        && fields.iter().all(|(key, field)| match key.as_str() {
            "account_ref" | "provider_ref" | "provider_revision" => field.is_string(),
            "source_ref" => field == "gateway",
            "request_tier" | "response_tier" | "response_model" | "outcome" | "evidence" => {
                identifier(field)
            }
            "tokens_known" => field.is_boolean(),
            "request_id" => field
                .as_str()
                .and_then(|v| v.strip_prefix("response:"))
                .is_some_and(|hash| {
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                }),
            _ => false,
        })
}

pub(super) fn local(record: &Value, route: &Value) -> bool {
    let Some(fields) = record.as_object() else {
        return false;
    };
    record["source"] == "gateway"
        && record["app"] == route["app"]
        && record["provider"] == route["provider_id"]
        && metadata(&record["metadata_v2"], route)
        && fields.iter().all(|(key, field)| match key.as_str() {
            "id" => field
                .as_str()
                .and_then(|v| v.strip_prefix("gateway:"))
                .is_some_and(|id| Uuid::parse_str(id).is_ok()),
            "app" | "source" | "provider" | "metadata_v2" => true,
            "cost_kind" => field == "unknown",
            "request_model" => {
                *field == route["model"]
                    || (route["protocol"] == "gemini"
                        && field
                            .as_str()
                            .is_some_and(|name| route["model"] == format!("models/{name}")))
            }
            "model" | "pricing_model" | "effort" | "tier" | "tier_source" => identifier(field),
            "at" | "input" | "output" | "cache_read" | "cache_write" | "requests"
            | "latency_ms" | "first_token_ms" | "status_code" | "revision" | "success_count" => {
                field.is_u64()
            }
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reject_raw_data_and_unrelated_references_before_accounting() {
        let route = json!({"provider_id":"p","account_id":"a","provider_revision":3,
            "app":"codex","model":"demo"});
        let record = json!({"source":"gateway","app":"codex","provider":"p","request_model":"demo",
            "id":format!("gateway:{}",Uuid::new_v4()),"input":7,"metadata_v2":{
                "source_ref":"gateway","provider_ref":"p","account_ref":"a",
                "provider_revision":"3","request_id":format!("response:{}","f".repeat(64))}});
        assert!(local(&record, &route));
        for (field, value) in [
            ("body", json!("raw")),
            ("input", json!({"text":"raw"})),
            ("model", json!("free text")),
            ("provider", json!("other")),
        ] {
            let mut invalid = record.clone();
            invalid[field] = value;
            assert!(!local(&invalid, &route));
        }
        for key in [
            "account_ref",
            "provider_revision",
            "request_id",
            "tool_call",
            "headers",
        ] {
            let mut invalid = record.clone();
            invalid["metadata_v2"][key] = json!("unexpected");
            assert!(!local(&invalid, &route));
        }
    }
}
