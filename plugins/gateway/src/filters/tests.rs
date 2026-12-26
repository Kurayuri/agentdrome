use super::*;
use crate::{REQUEST_LIMIT, Request};

fn fixture() -> (Value, Value) {
    let mut handlers = json!({});
    let mut pins = vec![];
    for stage in [Stage::Request, Stage::Privacy, Stage::Event] {
        let cap = stage.capability();
        let digest = "a".repeat(64);
        pins.push(
            json!({"stage":stage, "id":cap, "version":"1", "digest":digest,
            "timeout_ms":2000, "on_error":"stop"}),
        );
        handlers[cap] = json!({"id":cap,"version":"1","digest":digest, "bound":true,
            "effect":"read","permissions":["model-content"],"grants":[],"requires":[]});
    }
    (
        json!({"filters":pins,"adapter":{"id":"gateway","digest":null}}),
        handlers,
    )
}

fn post(path: &str) -> Request {
    Request {
        provider_id: "test".into(),
        revision: 2,
        generation: Some("test".into()),
        allow_retry: false,
        method: "POST".into(),
        path: path.into(),
        sse: false,
        body: String::new(),
    }
}

fn body_result(body: &[u8]) -> Value {
    json!({"version":1,"body":STANDARD.encode(body)})
}

#[test]
fn every_binding_and_permission_must_match_before_the_chain_is_usable() {
    let (route, handlers) = fixture();
    assert!(Chain::resolve(&route, None, "chat").is_err());
    assert!(Chain::resolve(&route, Some(&handlers), "gemini").is_err());
    assert!(Chain::resolve(&route, Some(&handlers), "anthropic").is_err());
    for (key, value) in [
        ("id", json!("other")),
        ("version", json!("other")),
        ("digest", json!("b".repeat(64))),
        ("bound", json!(false)),
        ("effect", json!("write")),
        ("permissions", json!(["model-content", "network"])),
        ("permissions", json!([])),
        ("grants", json!(["provider.resolve"])),
        ("requires", json!(["gateway.filter.privacy"])),
    ] {
        for other in [Some(value), None] {
            let mut changed = handlers.clone();
            let handler = &mut changed[Stage::Event.capability()];
            if let Some(value) = other {
                handler[key] = value;
            } else {
                handler.as_object_mut().unwrap().remove(key);
            }
            let error = Chain::resolve(&route, Some(&changed), "responses")
                .err()
                .unwrap();
            assert_eq!(error.report(), event_failure());
        }
    }
}

#[test]
fn incompatible_routes_order_and_failure_policies_are_not_silently_skipped() {
    let (route, handlers) = fixture();
    let mut other = route.clone();
    other["adapter"]["id"] = json!("external");
    assert!(Chain::resolve(&other, Some(&handlers), "chat").is_err());
    let pins = &route["filters"];
    for invalid in [
        Value::Null,
        json!([pins[1], pins[0]]),
        json!([pins[0], pins[0]]),
        json!([pins[2], pins[1]]),
        json!([{"stage":"unknown"}]),
    ] {
        let mut bad = route.clone();
        bad["filters"] = invalid;
        assert!(Chain::resolve(&bad, Some(&handlers), "chat").is_err());
    }
    for (key, value) in [
        ("timeout_ms", json!(2001)),
        ("on_error", json!("continue")),
        ("extra", json!(true)),
        ("digest", Value::Null),
    ] {
        let mut bad = route.clone();
        bad["filters"][1][key] = value;
        assert!(Chain::resolve(&bad, Some(&handlers), "chat").is_err());
    }
}

#[test]
fn absent_or_disabled_stages_and_get_never_invoke_request_filters() {
    let (route, handlers) = fixture();
    let mut req = post("v1/chat/completions");
    for disabled in [json!({}), json!({"filters":[]})] {
        let chain = Chain::resolve(&disabled, Some(&handlers), "chat").unwrap();
        assert!(chain.events("chat").is_none());
        chain
            .transform(&req, "chat", "m", &mut vec![], |_, _| panic!())
            .unwrap();
    }
    let chain = Chain::resolve(&route, Some(&handlers), "chat").unwrap();
    req.method = "GET".into();
    req.path = "v1/models".into();
    chain
        .transform(&req, "chat", "m", &mut vec![], |_, _| panic!())
        .unwrap();
    assert_eq!(chain.events("chat").unwrap().wire, "chat");
}

#[test]
fn callbacks_receive_only_the_current_exact_body_in_authorized_order() {
    let (route, handlers) = fixture();
    let chain = Chain::resolve(&route, Some(&handlers), "responses").unwrap();
    let original = br#"{ "model":"m","store":true,"metadata":{"user_id":"\u0061","memo":"private","safety_identifier":42},"input":[{"amount":1.23000,"id":900719925474099300001}],"stream":true}"#;
    let stored = br#"{"input":[{"amount":1.23000,"id":900719925474099300001}],"metadata":{"user_id":"\u0061","memo":"private","safety_identifier":42},"model":"m","store":false,"stream":true}"#;
    let redacted = br#"{"input":[{"amount":1.23000,"id":900719925474099300001}],"metadata":{"safety_identifier":42,"user_id":"\u0061"},"model":"m","store":false,"stream":true}"#;
    let mut calls = 0;
    let mut body = original.to_vec();
    chain
        .transform(
            &post("v1/responses"),
            "responses",
            "m",
            &mut body,
            |cap, message| {
                calls += 1;
                let (stage, expected, next): (_, &[u8], &[u8]) = match calls {
                    1 => (Stage::Request, original, stored),
                    2 => (Stage::Privacy, stored, redacted),
                    _ => panic!(),
                };
                assert_eq!(cap, stage.capability());
                assert_eq!(
                    message,
                    json!({"version":1,"protocol":"responses","body":STANDARD.encode(expected)})
                );
                Ok(body_result(next))
            },
        )
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(body, redacted);
}

#[test]
fn duplicate_input_keys_including_escaped_names_fail_before_disclosure() {
    let (route, handlers) = fixture();
    let chain = Chain::resolve(&route, Some(&handlers), "chat").unwrap();
    for duplicate in [
        r#"{"model":"m","stream":false,"stream":true}"#,
        r#"{"model":"m","messages":[{"key":1,"k\u0065y":1}]}"#,
        r#"{"model":"m","metadata":{"user_id":1,"user_id":null}}"#,
    ] {
        let mut body = duplicate.as_bytes().to_vec();
        let error = chain
            .transform(
                &post("v1/chat/completions"),
                "chat",
                "m",
                &mut body,
                |_, _| panic!(),
            )
            .unwrap_err();
        assert_eq!(
            error.report(),
            json!({"status":400,"filter_failure":"request"})
        );
    }
}

#[test]
fn invalid_output_never_reaches_the_following_stage_or_leaks_an_error() {
    let (route, handlers) = fixture();
    let chain = Chain::resolve(&route, Some(&handlers), "responses").unwrap();
    let original = br#"{"model":"m","stream":true,"n":900719925474099300001}"#;
    let valid = br#"{"model":"m","stream":true,"n":900719925474099300001,"store":false}"#;
    for reply in [
        Err(anyhow::anyhow!("private handler message")),
        Ok(json!([1, STANDARD.encode(valid)])),
        Ok(json!({"version":1,"body":STANDARD.encode(valid),"extra":false})),
        Ok(json!({"version":2,"body":STANDARD.encode(valid)})),
        Ok(json!({"version":1,"body":"?"})),
        Ok(body_result(br#"{"model":"m""#)),
        Ok(body_result(original)),
        Ok(body_result(
            br#"{"model":"x","stream":true,"n":900719925474099300001,"store":false}"#,
        )),
        Ok(body_result(
            br#"{"model":"m","stream":false,"n":900719925474099300001,"store":false}"#,
        )),
        Ok(body_result(
            br#"{"model":"m","stream":true,"n":900719925474099300002,"store":false}"#,
        )),
        Ok(body_result(
            br#"{"model":"m","stream":true,"n":900719925474099300001,"store":true,"store":false}"#,
        )),
    ] {
        let mut body = original.to_vec();
        let mut response = Some(reply);
        let error = chain
            .transform(
                &post("v1/responses"),
                "responses",
                "m",
                &mut body,
                |_, _| response.take().unwrap(),
            )
            .unwrap_err();
        assert_eq!(
            error.report(),
            json!({"status":502,"filter_failure":"request"})
        );
        assert_eq!(body, original);
    }
}

#[test]
fn privacy_preserves_safety_fields_and_nested_gemini_selectors() {
    let chain = Chain {
        stages: vec![Stage::Privacy],
    };
    let request = post("v1beta/models/m:countTokens");
    let original = br#"{"generateContentRequest":{"model":"models/m"},"metadata":{"user_id":"id","other":true}}"#;
    for invalid in [
        r#"{"generateContentRequest":{"model":"models/x"},"metadata":{"user_id":"id"}}"#,
        r#"{"generateContentRequest":{"model":"models/m","model":"models/m"},"metadata":{"user_id":"id"}}"#,
        r#"{"generateContentRequest":{"model":"models/m"}}"#,
        r#"{"generateContentRequest":{"model":"models/m"},"metadata":{"user_id":"changed"}}"#,
        r#"{"generateContentRequest":{"model":"models/m"},"metadata":{"user_id":"id","other":true}}"#,
        r#"{"generateContentRequest":{"model":"models/m"},"metadata":{"user_id":"id"},"store":false}"#,
    ] {
        let mut body = original.to_vec();
        let error = chain
            .transform(&request, "gemini", "m", &mut body, |_, _| {
                Ok(body_result(invalid.as_bytes()))
            })
            .unwrap_err();
        assert_eq!(
            error.report(),
            json!({"status":502,"filter_failure":"privacy"})
        );
    }
    for metadata in ["null", "{}", r#"{"private":"text"}"#] {
        let mut body = format!(r#"{{"metadata":{metadata}}}"#).into_bytes();
        chain
            .transform(&request, "gemini", "m", &mut body, |_, _| {
                Ok(body_result(b"{}"))
            })
            .unwrap();
        assert_eq!(body, b"{}");
    }
}

#[test]
fn transformed_request_limit_is_enforced_even_with_equal_base64_lengths() {
    let chain = Chain {
        stages: vec![Stage::Privacy],
    };
    for size in [REQUEST_LIMIT, REQUEST_LIMIT + 1, REQUEST_LIMIT + 3] {
        let mut output = br#"{"model":"m"}"#.to_vec();
        output.resize(size, b' ');
        let mut body = br#"{"model":"m"}"#.to_vec();
        let result = chain.transform(&post("v1/messages"), "anthropic", "m", &mut body, |_, _| {
            Ok(body_result(&output))
        });
        assert_eq!(result.is_ok(), size == REQUEST_LIMIT);
    }
}

#[test]
fn long_streams_may_cross_256_callbacks_but_stop_before_the_host_budget() {
    let (route, handlers) = fixture();
    let chain = Chain::resolve(&route, Some(&handlers), "chat").unwrap();
    let mut filter = chain.events("chat").unwrap();
    for _ in 0..4096 {
        assert!(filter.allow(b": ping\n\n", |_, _| Ok(json!({"version":1,"allow":true}))));
    }
    assert!(!filter.allow(b"data: [DONE]\n\n", |_, _| panic!()));
}

#[test]
fn only_an_explicit_event_decision_allows_unmodified_bytes() {
    let (route, handlers) = fixture();
    let chain = Chain::resolve(&route, Some(&handlers), "chat").unwrap();
    let mut filter = chain.events("chat").unwrap();
    let block = b"data: [DONE]\r\n\r\n";
    assert!(filter.allow(block, |cap, request| {
        assert_eq!(cap, "gateway.filter.event");
        assert_eq!(
            request,
            json!({"protocol":"chat","version":1,"body":STANDARD.encode(block)})
        );
        Ok(json!({"version":1,"allow":true}))
    }));
    for reply in [
        json!({"version":1,"allow":false}),
        json!({"version":1,"allow":1}),
        json!({"version":1,"allow":true,"body":"changed"}),
        json!({"version":2,"allow":true}),
        json!([1, true]),
        Value::Null,
    ] {
        assert!(!filter.allow(block, |_, _| Ok(reply)));
    }
    assert!(!filter.allow(block, |_, _| anyhow::bail!("private error")));
    assert_eq!(
        event_failure(),
        json!({"status":502,"filter_failure":"event"})
    );
}
