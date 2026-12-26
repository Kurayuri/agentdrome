use super::*;
use frames::LIMIT;

mod wires;

fn meter(protocol: &str, path: &str, request: &Value) -> Meter {
    Meter::new(
        protocol,
        path,
        request,
        Target {
            provider: "provider",
            account: "account",
            revision: 3,
        },
    )
}

use serde_json::json;

#[test]
fn fragmented_stream_uses_actual_tier_and_ignores_text() {
    let stream = concat!(
        "event: response.output_text.delta\r\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"secret\"}\r\n\r\n",
        "data: {\"type\":\"response.completed\",\n",
        "data: \"response\":{\"model\":\"actual\",\"service_tier\":\"priority\",\"usage\":",
        "{\"input_tokens\":50,\"input_tokens_details\":{\"cached_tokens\":15,\"cache_write_tokens\":5},",
        "\"output_tokens\":9}}}\n\ndata: [DONE]\n\n"
    );
    for size in [1, 2, 3, 16, 63, 300, 1024] {
        let mut meter = meter(
            "responses",
            "v1/responses",
            &json!({"model":"asked","service_tier":"default"}),
        );
        for chunk in stream.as_bytes().chunks(size) {
            meter.append(chunk, true);
        }
        let report = meter.finish(200, true);
        assert_eq!(report.tier.as_deref(), Some("priority"));
        assert_eq!(report.tier_source.as_deref(), Some("response"));
        assert_eq!(
            (
                report.input,
                report.cache_read,
                report.cache_write,
                report.output
            ),
            (30, 15, 5, 9)
        );
        assert_eq!(report.model, "actual");
        assert!(report.first_token_ms.is_some());
        assert!(!serde_json::to_string(&report).unwrap().contains("secret"));
    }
}
#[test]
fn split_line_endings_and_named_events_preserve_one_response() {
    for eol in ["\n", "\r\n", "\r"] {
        for outcome in ["completed", "failed", "cancelled", "incomplete"] {
            let stream = format!(
                "event: response.{outcome}{eol}data: {{\"model\":\"actual\",{eol}data: \"usage\":{{\"input_tokens\":6,\"output_tokens\":4}}}}{eol}{eol}"
            );
            for size in [1, 2, 3, 15, 32, 200] {
                let mut m = meter("responses", "v1/responses", &Value::Null);
                for part in stream.as_bytes().chunks(size) {
                    m.append(part, true);
                }
                assert!(m.terminal());
                let record = m.finish(200, true);
                let status = if outcome == "completed" {
                    "success"
                } else {
                    outcome
                };
                assert_eq!(record.metadata.unwrap().outcome.as_deref(), Some(status));
                assert_eq!((record.input, record.output), (6, 4));
                assert_eq!(record.model, "actual");
            }
        }
    }
}

#[test]
fn incomplete_json_needs_evidence_of_success() {
    for body in [
        "",
        "{}",
        "null",
        "not json",
        "{\"usage\":",
        r#"{"status":"in_progress","usage":{"input_tokens":5,"output_tokens":1}}"#,
        r#"{"status":"queued"}"#,
        r#"{"type":"response.created","response":{"model":"demo"}}"#,
    ] {
        let mut m = meter("responses", "v1/responses", &Value::Null);
        m.append(body.as_bytes(), false);
        let row = m.finish(200, false);
        assert_eq!(row.success_count, Some(0));
        assert!(!row.tokens_known());
        assert_eq!(row.metadata.unwrap().outcome.as_deref(), Some("incomplete"));
    }
    for body in [r#"{"status":"completed"}"#, r#"{"output":[]}"#] {
        let mut m = meter("responses", "v1/responses", &Value::Null);
        m.append(body.as_bytes(), false);
        let row = m.finish(200, false);
        assert_eq!(row.success_count, Some(1));
        assert!(!row.tokens_known());
    }
}

#[test]
fn null_breakdowns_cannot_be_priced_as_measured_zeroes() {
    let raw = json!({"input_tokens":3,"output_tokens":1});
    assert!(responses(&raw).is_some());
    for invalid in [
        Value::Null,
        json!(""),
        json!({"cached_tokens":null}),
        json!({"cache_write_tokens":null}),
    ] {
        let mut bad = raw.clone();
        bad["input_tokens_details"] = invalid;
        assert!(responses(&bad).is_none());
    }
    let gem = json!({"promptTokenCount":5,"candidatesTokenCount":2,"thoughtsTokenCount":1});
    assert!(gemini(&gem).is_some());
    for counter in [
        "cachedContentTokenCount",
        "toolUsePromptTokenCount",
        "candidatesTokenCount",
        "thoughtsTokenCount",
    ] {
        let mut bad = gem.clone();
        bad[counter] = Value::Null;
        assert!(gemini(&bad).is_none());
    }
}

#[test]
fn http_rejection_preserves_only_explicit_measurements() {
    for (protocol, body) in [
        (
            "responses",
            json!({"status":"completed","usage":{"input_tokens":4,"output_tokens":2}}),
        ),
        (
            "gemini",
            json!({"error":{"message":"private"},"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2}}),
        ),
    ] {
        let mut m = meter(protocol, "v1/models/test:generateContent", &Value::Null);
        m.append(body.to_string().as_bytes(), false);
        let row = m.finish(429, false);
        row.validate().unwrap();
        assert_eq!(row.success_count, Some(0));
        assert_eq!((row.input, row.output), (4, 2));
        assert!(!serde_json::to_string(&row).unwrap().contains("private"));
        assert_eq!(row.metadata.unwrap().outcome.as_deref(), Some("failed"));
    }
}

#[test]
fn gemini_cumulative_tokens_are_never_summed() {
    let mut meter = meter(
        "gemini",
        "v1beta/models/test:streamGenerateContent",
        &json!({}),
    );
    for n in [1, 2, 5] {
        let item = json!({"usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":4,
                "thoughtsTokenCount":3,"toolUsePromptTokenCount":1,"candidatesTokenCount":n,"serviceTier":"flex"}});
        meter.append(format!("data: {item}\n\n").as_bytes(), true);
    }
    let report = meter.finish(200, true);
    assert_eq!((report.input, report.output, report.cache_read), (9, 8, 4));
    assert_eq!(report.tier.as_deref(), Some("flex"));
    assert_eq!(report.model, "test");
}
#[test]
fn gemini_partial_or_invalid_counter_cannot_replace_a_final_sample() {
    let mut meter = meter("gemini", "v1/models/demo:generateContent", &Value::Null);
    let start = json!({"modelVersion":"measured","usageMetadata":{"serviceTier":"priority",
            "promptTokenCount":4,"totalTokenCount":4}});
    meter.observe(&start);
    assert!(meter.sample.is_none());
    let complete = json!({"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":7}});
    meter.observe(&complete);
    meter.observe(&json!({"usageMetadata":{"promptTokenCount":4,"cachedContentTokenCount":6,"candidatesTokenCount":9}}));
    assert!(meter.sample.is_none());
    meter.observe(&complete);
    let usage = meter.finish(200, true);
    assert_eq!(usage.model, "measured");
    assert_eq!(usage.tier.as_deref(), Some("priority"));
}
#[test]
fn missing_or_inconsistent_usage_is_not_zero() {
    for body in [
        json!({}),
        json!({"usage":{"input_tokens":3,"output_tokens":1,
                "input_tokens_details":{"cached_tokens":4}}}),
    ] {
        let mut meter = meter(
            "responses",
            "v1/responses",
            &json!({"service_tier":"priority"}),
        );
        meter.append(body.to_string().as_bytes(), false);
        assert!(!meter.finish(200, false).tokens_known());
    }
    let mut meter = meter(
        "responses",
        "v1/responses",
        &json!({"service_tier":"priority"}),
    );
    meter.append(br#"{"usage":{"input_tokens":4,"output_tokens":2}}"#, false);
    let report = meter.finish(200, false);
    assert_eq!(report.tier.as_deref(), Some("priority"));
    assert_eq!(report.tier_source.as_deref(), Some("request"));
    assert!(report.metadata.unwrap().response_tier.is_none());
}
#[test]
fn oversized_event_does_not_poison_the_next() {
    let mut meter = meter("responses", "v1/responses", &Value::Null);
    meter.append(&vec![1; LIMIT + 1], true);
    meter.append(b"\n\n", true);
    meter.append(
        b"data: {\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}\n\n",
        true,
    );
    assert_eq!(meter.finish(200, true).input, 2);
}

#[test]
fn response_downgrade_preserves_request_and_verified_assignment() {
    let request =
        json!({"model":"requested", "service_tier":"priority", "reasoning":{"effort":"high"}});
    let mut meter = meter("responses", "v1/responses", &request);
    let expected = observed::response_ref(&json!("resp_private"));
    let chunks = [
        json!({"type":"response.created","response":{"id":"resp_private","model":"observed","service_tier":"priority"}}),
        json!({"type":"response.completed","response":{"service_tier":"default","reasoning":{"effort":"low"},
            "usage":{"input_tokens":20,"output_tokens":8}}}),
    ];
    for event in chunks {
        for byte in format!("data: {event}\r\n\r\n").as_bytes().chunks(1) {
            meter.append(byte, true);
        }
    }
    let usage = meter.finish(200, true);
    usage.validate().unwrap();
    let meta = usage.metadata.as_ref().unwrap();
    assert_eq!(meta.evidence, Evidence::Verified);
    assert_eq!(meta.account_ref.as_deref(), Some("account"));
    assert_eq!(meta.provider_ref.as_deref(), Some("provider"));
    assert_eq!(meta.provider_revision.as_deref(), Some("3"));
    assert_eq!(meta.request_id, expected);
    assert_eq!(meta.request_tier.as_deref(), Some("priority"));
    assert_eq!(meta.response_tier.as_deref(), Some("default"));
    assert_eq!(meta.response_model.as_deref(), Some("observed"));
    assert_eq!(usage.request_model.as_deref(), Some("requested"));
    assert_eq!(usage.pricing_model.as_deref(), Some("observed"));
    assert_eq!(usage.effort.as_deref(), Some("high"));
    assert_eq!(usage.tier.as_deref(), Some("default"));
    assert!(
        !serde_json::to_string(&usage)
            .unwrap()
            .contains("resp_private")
    );
}

#[test]
fn failure_cancellation_and_partial_results_retain_only_known_measurements() {
    let mut meter = meter("responses", "v1/responses", &json!({"model":"x"}));
    let before = meter.provisional(None);
    let rejection = meter.failed(Some(429));
    meter.append(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"private\"}\n\n",
        true,
    );
    let cancelled = meter.provisional(Some(200));
    assert_eq!(before.id, rejection.id);
    assert_eq!(before.id, cancelled.id);
    assert!(cancelled.first_token_ms.is_some());
    assert_eq!(cancelled.latency_ms, None);
    meter.append(
        b"data: {\"type\":\"response.failed\",\"response\":{\"error\":\"private\"}}\n\n",
        true,
    );
    assert!(meter.terminal());
    let failed = meter.finish(200, true);
    for (row, outcome) in [
        (cancelled, "cancelled"),
        (rejection, "failed"),
        (failed, "failed"),
    ] {
        row.validate().unwrap();
        assert_eq!(
            row.metadata.as_ref().unwrap().outcome.as_deref(),
            Some(outcome)
        );
        assert!(!row.tokens_known());
        assert_eq!(row.success_count, Some(0));
        assert_eq!(row.cost_usd, None);
        assert!(!serde_json::to_string(&row).unwrap().contains("private"));
    }
}

#[test]
fn gemini_finished_candidates_do_not_require_usage_and_accept_trailing_measurements() {
    let path = "v1/models/demo:streamGenerateContent";
    let stop =
        json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"synthetic"}]}}]});
    let mut stream = meter("gemini", path, &Value::Null);
    for message in format!("data: {stop}\r\n\r\n").as_bytes().chunks(3) {
        stream.append(message, true);
    }
    assert!(stream.changed());
    let provisional = stream.provisional(Some(200));
    let final_row = stream.finish(200, true);
    assert_eq!(provisional.id, final_row.id);
    for row in [provisional, final_row] {
        assert_eq!(row.success_count, Some(1));
        assert!(!row.tokens_known());
        assert_eq!(row.metadata.unwrap().outcome.as_deref(), Some("success"));
    }
    for initial in [None, Some(8)] {
        let mut stream = meter("gemini", path, &Value::Null);
        let mut first = stop.clone();
        if let Some(tokens) = initial {
            first["usageMetadata"] = json!({"promptTokenCount":4,"candidatesTokenCount":tokens});
        }
        stream.append(format!("data: {first}\n\n").as_bytes(), true);
        assert!(!stream.terminal());
        assert!(stream.changed());
        let old = stream.provisional(Some(200));
        let tail = json!({"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":12}});
        stream.append(format!("data: {tail}\n\n").as_bytes(), true);
        assert!(stream.changed());
        let next = stream.provisional(Some(200));
        let final_row = stream.finish(200, true);
        for row in [next, final_row] {
            assert_eq!(old.id, row.id);
            assert!(row.tokens_known());
            assert_eq!((row.input, row.output), (4, 12));
            assert_eq!(row.success_count, Some(1));
        }
    }
}

#[test]
fn explicit_zero_is_distinct_from_missing_usage_in_json() {
    let mut meter = meter("responses", "v1/responses", &json!({}));
    let body = json!({"status":"incomplete","usage":{"input_tokens":0,"output_tokens":0}});
    meter.append(body.to_string().as_bytes(), false);
    let usage = meter.finish(200, false);
    assert!(usage.tokens_known());
    assert_eq!(
        usage.metadata.unwrap().outcome.as_deref(),
        Some("incomplete")
    );
    assert_eq!(usage.success_count, Some(0));
}
