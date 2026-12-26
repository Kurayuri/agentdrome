use super::{Meter, meter};
use agentdrome_metrics::{Usage, observed};
use serde_json::{Value, json};

const CHAT: &str = "v1/chat/completions";
const MESSAGES: &str = "v1/messages";

fn event(m: &mut Meter, kind: &str, data: Value, width: usize) {
    let name = if kind.is_empty() {
        String::new()
    } else {
        format!("event: {kind}\r\n")
    };
    for chunk in format!("{name}data: {data}\r\n\r\n")
        .as_bytes()
        .chunks(width)
    {
        m.append(chunk, true);
    }
}

fn assert_measurement(row: &Usage, counters: (u64, u64, u64, u64), success: bool) {
    row.validate().unwrap();
    assert_eq!(row.success_count, Some(u64::from(success)));
    assert!(row.tokens_known());
    assert_eq!(
        (row.input, row.cache_read, row.cache_write, row.output),
        counters
    );
    assert!(!serde_json::to_string(row).unwrap().contains("private"));
}

#[test]
fn chat_json_uses_the_actual_model_and_does_not_add_reasoning_twice() {
    let request = json!({"model":"asked", "reasoning_effort":"high", "service_tier":"priority"});
    let mut m = meter("chat", CHAT, &request);
    let body = json!({"id":"chatcmpl-private","model":"observed","service_tier":"default",
        "choices":[{"message":{"tool_calls":[{"id":"private","function":{"name":"private"}}]},
            "finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":17,"prompt_tokens_details":{"cached_tokens":11,"cache_write_tokens":2},
            "completion_tokens":8, "completion_tokens_details":{"reasoning_tokens":5}}});
    m.append(body.to_string().as_bytes(), false);
    let row = m.finish(200, false);
    assert_measurement(&row, (4, 11, 2, 8), true);
    assert_eq!(row.model, "observed");
    assert_eq!(row.pricing_model.as_deref(), Some("observed"));
    assert_eq!(row.effort.as_deref(), Some("high"));
    assert_eq!(row.tier.as_deref(), Some("default"));
    assert_eq!(
        row.metadata.unwrap().request_id,
        observed::response_ref(&body["id"])
    );
    assert!(row.first_token_ms.is_none());
}

#[test]
fn chat_waits_for_all_choices_then_accepts_a_usage_only_trailer() {
    for width in [1, 2, 17, 1024] {
        let mut m = meter("chat", CHAT, &json!({"model":"asked","n":2,"stream":true}));
        event(
            &mut m,
            "",
            json!({"model":"seen","choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}),
            width,
        );
        assert!(m.first_token_ms.is_none());
        event(
            &mut m,
            "",
            json!({"choices":[{"index":1,"delta":{"tool_calls":[
            {"id":"private","function":{"arguments":"private"}}]}}],"usage":null}),
            width,
        );
        assert!(m.first_token_ms.is_some());
        event(
            &mut m,
            "",
            json!({"choices":[{"index":1,"delta":{},"finish_reason":"tool_calls"}],
                 "usage":{"prompt_tokens":9,"completion_tokens":1}}),
            width,
        );
        let early = m.provisional(Some(200));
        assert!(!early.tokens_known());
        assert_eq!(early.success_count, Some(0));
        event(
            &mut m,
            "",
            json!({"choices":[{"index":0,"finish_reason":"stop"}],"usage":null}),
            width,
        );
        assert!(!m.terminal());
        let finished = m.provisional(Some(200));
        assert_eq!(finished.success_count, Some(1));
        assert!(!finished.tokens_known());
        event(
            &mut m,
            "",
            json!({"choices":[],"usage":{"prompt_tokens":9,"prompt_cache_hit_tokens":5,
            "prompt_cache_miss_tokens":4,"completion_tokens":8}}),
            width,
        );
        assert_measurement(&m.provisional(Some(200)), (4, 5, 0, 8), true);
        m.append(b"data: [DONE]\n\n", true);
        assert!(m.terminal());
        let row = m.finish(200, true);
        assert_eq!(row.id, early.id);
        assert_measurement(&row, (4, 5, 0, 8), true);
        assert_eq!(row.model, "seen");
    }
}

#[test]
fn anthropic_json_keeps_input_and_cache_categories_disjoint() {
    for aggregate in [false, true] {
        let mut m = meter(
            "anthropic",
            MESSAGES,
            &json!({"model":"asked","output_config":{"effort":"high"}}),
        );
        let mut body = json!({"type":"message","id":"msg_private","model":"actual","stop_reason":"tool_use",
            "content":[{"type":"tool_use","name":"private","input":{"secret":"private"}}],
            "usage":{"input_tokens":1,"cache_read_input_tokens":10,"service_tier":"standard",
                "cache_creation":{"ephemeral_5m_input_tokens":3,"ephemeral_1h_input_tokens":8},"output_tokens":2}});
        if aggregate {
            body["usage"]["cache_creation_input_tokens"] = json!(11);
        }
        m.append(body.to_string().as_bytes(), false);
        let row = m.finish(200, false);
        assert_measurement(&row, (1, 10, 11, 2), true);
        assert_eq!(row.model, "actual");
        assert_eq!(row.tier.as_deref(), Some("standard"));
        assert_eq!(row.effort.as_deref(), Some("high"));
        assert!(row.first_token_ms.is_none());
        assert_eq!(
            row.metadata.unwrap().request_id,
            observed::response_ref(&body["id"])
        );
    }
}

fn start(m: &mut Meter, width: usize) {
    event(
        m,
        "message_start",
        json!({"message":{"id":"msg_private","model":"actual","usage":{
        "input_tokens":8,"cache_read_input_tokens":12,"cache_creation_input_tokens":3,"output_tokens":1}}}),
        width,
    );
}

#[test]
fn anthropic_stream_combines_start_and_last_delta_only_on_message_stop() {
    for width in [1, 2, 17, 1024] {
        let mut m = meter(
            "anthropic",
            MESSAGES,
            &json!({"model":"asked","stream":true}),
        );
        start(&mut m, width);
        assert!(!m.provisional(Some(200)).tokens_known());
        assert!(m.first_token_ms.is_none());
        event(
            &mut m,
            "content_block_delta",
            json!({"delta":{"type":"input_json_delta","partial_json":"private"}}),
            width,
        );
        assert!(m.first_token_ms.is_some());
        for n in [4, 7, 8] {
            event(
                &mut m,
                "",
                json!({"type":"message_delta","usage":{"output_tokens":n}}),
                width,
            );
        }
        event(&mut m, "", json!({"type":"ping"}), width);
        event(
            &mut m,
            "message_delta",
            json!({"delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":12}}),
            width,
        );
        let pending = m.provisional(Some(200));
        assert!(!pending.tokens_known());
        assert!(!m.terminal());
        event(&mut m, "message_stop", json!({}), width);
        assert!(m.terminal());
        let row = m.finish(200, true);
        assert_measurement(&row, (8, 12, 3, 12), true);
        assert_eq!(row.model, "actual");
        assert_eq!(row.id, pending.id);
    }
}

#[test]
fn absent_or_malformed_breakdowns_do_not_produce_false_credits() {
    for usage in [
        Value::Null,
        json!({"prompt_tokens":4,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":5}}),
        json!({"prompt_tokens":4,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":null}}),
        json!({"prompt_tokens":4,"completion_tokens":2,"prompt_cache_hit_tokens":2,"prompt_cache_miss_tokens":4}),
        json!({"prompt_tokens":4,"completion_tokens":2,"prompt_cache_hit_tokens":1,"prompt_tokens_details":{"cached_tokens":2}}),
    ] {
        let mut m = meter("chat", CHAT, &Value::Null);
        event(
            &mut m,
            "",
            json!({"choices":[{"finish_reason":"stop"}],"usage":usage}),
            3,
        );
        let row = m.finish(200, true);
        assert!(!row.tokens_known());
        assert_eq!(row.success_count, Some(1));
    }
    for usage in [
        Value::Null,
        json!({"output_tokens":null}),
        json!({"cache_creation_input_tokens":null,"output_tokens":2}),
    ] {
        let mut m = meter("anthropic", MESSAGES, &Value::Null);
        start(&mut m, 3);
        event(&mut m, "message_delta", json!({"usage":usage}), 3);
        event(&mut m, "message_stop", json!({}), 3);
        let row = m.finish(200, true);
        assert!(!row.tokens_known());
        assert_eq!(row.success_count, Some(1));
    }
}

#[test]
fn partial_stream_cancellation_or_failure_never_promotes_early_usage() {
    for (wire, path, delta) in [
        (
            "chat",
            CHAT,
            json!({"choices":[{"delta":{"content":"private"}}],"usage":{"prompt_tokens":1,"completion_tokens":4}}),
        ),
        (
            "anthropic",
            MESSAGES,
            json!({"type":"content_block_delta","delta":{"text":"private"}}),
        ),
        (
            "gemini",
            "v1/models/test:streamGenerateContent",
            json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"private"}}]}}]}),
        ),
        (
            "responses",
            "v1/responses",
            json!({"type":"response.function_call_arguments.delta","delta":"private"}),
        ),
    ] {
        let mut m = meter(wire, path, &Value::Null);
        if wire == "anthropic" {
            start(&mut m, 3);
        }
        event(&mut m, "", delta, 3);
        let pending = m.provisional(Some(200));
        assert!(pending.first_token_ms.is_some());
        assert!(!pending.tokens_known());
        assert_eq!(
            pending.metadata.unwrap().outcome.as_deref(),
            Some("cancelled")
        );
        event(&mut m, "error", json!({"error":{"message":"private"}}), 2);
        assert!(m.terminal());
        let row = m.finish(200, true);
        row.validate().unwrap();
        assert!(!row.tokens_known());
        assert_eq!(row.id, pending.id);
        assert!(!serde_json::to_string(&row).unwrap().contains("private"));
        assert_eq!(row.metadata.unwrap().outcome.as_deref(), Some("failed"));
    }
}

#[test]
fn http_errors_only_keep_explicit_usage_and_zero_is_measurable() {
    for (wire, path, usage) in [
        (
            "chat",
            CHAT,
            json!({"prompt_tokens":0,"completion_tokens":0}),
        ),
        (
            "anthropic",
            MESSAGES,
            json!({"input_tokens":0,"output_tokens":0}),
        ),
    ] {
        let mut m = meter(wire, path, &Value::Null);
        let body = json!({"type":"error","error":{"message":"private"},"usage":usage});
        m.append(body.to_string().as_bytes(), false);
        let row = m.finish(429, false);
        assert_measurement(&row, (0, 0, 0, 0), false);
        assert_eq!(row.metadata.unwrap().outcome.as_deref(), Some("failed"));
    }
}
