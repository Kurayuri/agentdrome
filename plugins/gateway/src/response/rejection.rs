//! Retries require an explicit, complete rate-limit envelope. Unknown fields
//! (including any usage or content), duplicated keys and conflicting codes
//! make the response ineligible, even when the HTTP status was 429.
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rejection {
    error: Detail,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detail {
    #[serde(rename = "type")]
    kind: Option<String>,
    status: Option<String>,
    code: Option<Value>,
    #[serde(rename = "message")]
    _message: Option<String>,
    #[serde(rename = "param")]
    _param: Option<String>,
}

pub(super) fn explicit(body: &[u8]) -> bool {
    let Ok(rejection) = serde_json::from_slice::<Rejection>(body) else {
        return false;
    };
    if rejection.kind.is_some_and(|kind| kind != "error") {
        return false;
    }
    let Detail {
        kind, code, status, ..
    } = rejection.error;
    let rate_limit = |v: &str| matches!(v, "rate_limit_error" | "rate_limit_exceeded");
    if let Some(status) = status {
        return status == "RESOURCE_EXHAUSTED" && kind.is_none() && code.is_some_and(|v| v == 429);
    }
    let known_type = kind.as_deref().is_some_and(rate_limit);
    let known_code = code
        .as_ref()
        .and_then(Value::as_str)
        .is_some_and(rate_limit);
    (known_type && (code.is_none() || known_code)) || (kind.is_none() && known_code)
}

#[cfg(test)]
mod tests {
    use super::explicit;

    #[test]
    fn only_complete_rate_limit_envelopes_can_authorize_another_send() {
        for valid in [
            r#"{"error":{"code":"rate_limit_exceeded","message":"wait","param":null}}"#,
            r#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
            r#"{"error":{"status":"RESOURCE_EXHAUSTED","code":429}}"#,
        ] {
            assert!(explicit(valid.as_bytes()), "{valid}");
        }
        for invalid in [
            r#"{"error":{"message":"rate_limit_error"}}"#,
            r#"{"error":{"type":"rate_limit_error","usage":{}}}"#,
            r#"{"error":{"code":"rate_limit_exceeded"},"usage":null}"#,
            r#"{"error":{"status":"RESOURCE_EXHAUSTED","code":500}}"#,
            r#"{"error":{"code":"invalid_request","type":"rate_limit_error"}}"#,
            r#"{"error":{"code":"billable","code":"rate_limit_exceeded"}}"#,
            r#"{"error":{"type":"rate_limit_error"}}{"data":1}"#,
            r#"{"error":{"type":"rate_limit_error"}"#,
        ] {
            assert!(!explicit(invalid.as_bytes()), "{invalid}");
        }
    }
}
