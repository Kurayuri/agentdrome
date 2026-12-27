//! Select only the metadata shared by a transcript and an upstream response.
//! Neither the request body nor arbitrary response text belongs in a ledger.
use serde_json::Value;
use sha2::{Digest, Sha256};

/// A completed Grok Build turn can sum multiple API calls to each model.
/// Preserve the existing wire key and request count for both imported and
/// freshly scanned rows. Neither implies a single request's context or timing.
pub fn prompt_model_group(app: &str, source: &str) -> bool {
    app == "grokbuild" && source == "grok_session"
}

/// Model names can use provider/model syntax. Reject free text and file paths.
pub fn model(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 160
        && !value.starts_with(['/', '.'])
        && !value.contains("..")
        && !value.contains("//")
        && !value.starts_with("sk-")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/".contains(&b)))
    .then(|| value.to_owned())
}

/// Correlate a response ID, not a session, conversation, tool call or trace.
/// Keep opaque upstream IDs out of the cross-device metadata extension.
pub fn response_ref(id: &Value) -> Option<String> {
    let id = id.as_str()?;
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    {
        return None;
    }
    Some(format!("response:{:x}", Sha256::digest(id.as_bytes())))
}

/// Earlier rollouts embedded a response ID (or a line fallback) in a
/// compaction row key. Hash the complete old key, including its page, so that
/// a v1 ledger can recognize a rescan without disclosing the original ID.
pub fn supplement_ref(legacy_id: &str) -> Option<String> {
    let (page, response) = legacy_id
        .strip_prefix("codex_session:thread-v1:")?
        .split_once(":usage:")?;
    if page.is_empty() || response.is_empty() {
        return None;
    }
    Some(format!(
        "codex_session:supplement-v2:{:x}",
        Sha256::digest(legacy_id.as_bytes())
    ))
}

fn speed(value: &Value) -> Option<String> {
    match value.as_str()? {
        "fast" => Some("fast".into()),
        "standard" => Some("default".into()),
        _ => None,
    }
}

fn tier(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    matches!(
        value,
        "auto" | "default" | "standard" | "flex" | "priority" | "fast" | "ultrafast" | "scale"
    )
    .then(|| value.to_owned())
}

pub fn request_tier(value: &Value) -> Option<String> {
    speed(&value["speed"])
        .or_else(|| tier(&value["service_tier"]))
        .or_else(|| tier(&value["serviceTier"]))
}

pub fn response_tier(value: &Value) -> Option<String> {
    speed(&value["usage"]["speed"])
        .or_else(|| request_tier(value))
        .or_else(|| tier(&value["usage"]["service_tier"]))
        .or_else(|| tier(&value["usageMetadata"]["serviceTier"]))
}

/// Respect explicit nulls. A nested override can clear a stale outer setting.
pub fn effort(value: &Value) -> Option<String> {
    let level = [
        "/reasoning/effort",
        "/output_config/effort",
        "/effort",
        "/reasoning_effort",
        "/collaboration_mode/settings/reasoning_effort",
    ]
    .iter()
    .find_map(|path| value.pointer(path))?
    .as_str()?;
    matches!(
        level,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    )
    .then(|| level.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_supplements_have_an_unambiguous_opaque_alias() {
        let key = supplement_ref("codex_session:thread-v1:s:usage:resp_42").unwrap();
        assert_eq!(
            key,
            "codex_session:supplement-v2:641c11d0aacca119cc74efe87d4e4adde256f74eafd18dff88a718f747e179aa"
        );
        assert!(supplement_ref(&key).is_none());
        assert!(supplement_ref("codex_session:thread-v1:s:1").is_none());
        assert!(supplement_ref("agy:s:usage:resp_42").is_none());
        assert_ne!(
            supplement_ref("codex_session:thread-v1:t:usage:resp_42"),
            Some(key)
        );
    }

    #[test]
    fn accept_only_metering_identifiers_and_known_settings() {
        assert_eq!(
            model("vendor/model-v1:2").as_deref(),
            Some("vendor/model-v1:2")
        );
        for text in [
            "",
            "free text",
            "/tmp/log",
            "https://example.invalid",
            "sk-private",
        ] {
            assert!(model(text).is_none());
        }
        for invalid in ["", "free text", "/tmp/log", "https://example.invalid"] {
            assert!(response_ref(&json!(invalid)).is_none());
        }
        let id = response_ref(&json!("resp_42")).unwrap();
        assert_eq!(Some(&id), response_ref(&json!("resp_42")).as_ref());
        assert!(!id.contains("resp_42"));
        assert_ne!(Some(id), response_ref(&json!("resp_24")));
        assert!(effort(&json!({"effort":null, "reasoning_effort":"high"})).is_none());
        assert_eq!(
            effort(&json!({"collaboration_mode":{"settings":{"reasoning_effort":"xhigh"}}}))
                .as_deref(),
            Some("xhigh")
        );
        assert!(request_tier(&json!({"service_tier":"prompt"})).is_none());
        assert_eq!(
            response_tier(&json!({"usage":{"speed":"standard"},"service_tier":"priority"}))
                .as_deref(),
            Some("default")
        );
    }
}
