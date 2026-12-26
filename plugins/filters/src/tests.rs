use super::*;
use agentdrome_plugin_sdk::Role;

fn sample(stage: Stage, protocol: &str, body: &[u8]) -> Call {
    Call {
        node: "here".into(),
        local_node: "here".into(),
        app: if protocol == "gemini" { "agy" } else { "codex" }.into(),
        instance: "default".into(),
        capability: stage.capability().into(),
        phase: Phase::Query,
        hub_id: None,
        preview: None,
        role: Role::Standalone,
        input: json!({"version":1,"protocol":protocol,"body":STANDARD.encode(body)}),
    }
}

fn output(stage: Stage, protocol: &str, body: &[u8]) -> Vec<u8> {
    let result = apply(stage, &sample(stage, protocol, body)).unwrap();
    assert_eq!(result.as_object().unwrap().len(), 2);
    assert_eq!(result["version"], 1);
    STANDARD.decode(result["body"].as_str().unwrap()).unwrap()
}

#[test]
fn request_filter_changes_only_the_storage_flag_and_preserves_raw_arguments() {
    let input = br#"{"store":true,"model":"m","metadata":{"trace":"private"},"input":[{"store":true,"arguments":{"f":0.0000100,"n":90071992547409930009999,"text":"\u0061"}}]}"#;
    for protocol in ["chat", "responses"] {
        let got = output(Stage::Store, protocol, input);
        let mut expected: Value = serde_json::from_slice(input).unwrap();
        expected["store"] = json!(false);
        assert_eq!(serde_json::from_slice::<Value>(&got).unwrap(), expected);
        assert!(std::str::from_utf8(&got).unwrap().contains(
            r#"[{"store":true,"arguments":{"f":0.0000100,"n":90071992547409930009999,"text":"\u0061"}}]"#));
        assert_eq!(output(Stage::Store, protocol, &got), got);
        let added = output(Stage::Store, protocol, br#"{"model":"m"}"#);
        assert_eq!(
            serde_json::from_slice::<Value>(&added).unwrap(),
            json!({"model":"m","store":false})
        );
    }
    for protocol in ["anthropic", "gemini"] {
        assert!(apply(Stage::Store, &sample(Stage::Store, protocol, input)).is_none());
    }
}

#[test]
fn metadata_filter_keeps_safety_identifiers_messages_and_nested_fields() {
    let input = json!({"model":"m","user":"user","safety_identifier":"s","store":true,
        "safetySettings":[{"category":"one"}],"messages":[{"content":"metadata","metadata":{"private":1}}],
        "metadata":{"trace":"drop","nested":{"extra":2},"user_id":"keep","safety_identifier":"also-keep"}});
    let mut expected = input.clone();
    expected["metadata"] = json!({"user_id":"keep","safety_identifier":"also-keep"});
    for protocol in ["responses", "chat", "anthropic", "gemini"] {
        let body = output(
            Stage::Metadata,
            protocol,
            &serde_json::to_vec(&input).unwrap(),
        );
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
        assert_eq!(output(Stage::Metadata, protocol, &body), body);
    }
    let noop = br#"{ "contents" : [], "safetySettings" : [] }"#;
    assert_eq!(output(Stage::Metadata, "gemini", noop), noop);
    for metadata in [
        json!(null),
        json!({}),
        json!("private"),
        json!({"user":"drop"}),
    ] {
        let raw = serde_json::to_vec(&json!({"model":"m","metadata":metadata})).unwrap();
        assert_eq!(
            output(Stage::Metadata, "responses", &raw),
            br#"{"model":"m"}"#
        );
    }
}

#[test]
fn preserve_literal_arguments_and_require_named_envelope_fields() {
    let request = br#"{ "temperature":1.2000, "metadata":{"debug":true,"user_id":"\u0061","safety_identifier":"ok"},"store":null }"#;
    let encoded = output(Stage::Store, "chat", request);
    let stripped = output(Stage::Metadata, "chat", &encoded);
    assert_eq!(
        stripped,
        br#"{"metadata":{"safety_identifier":"ok","user_id":"\u0061"},"store":false,"temperature":1.2000}"#
    );
    let noop = br#"{ "store" : false, "metadata" : { "user_id" : "demo" } }"#;
    for stage in [Stage::Store, Stage::Metadata] {
        assert_eq!(output(stage, "chat", noop), noop);
        let mut positional = sample(stage, "chat", noop);
        positional.input = json!([1, "chat", STANDARD.encode(noop)]);
        assert!(apply(stage, &positional).is_none());
    }
}

#[test]
fn malformed_and_ambiguous_json_is_never_normalized() {
    for bad in [
        r#"{"model":"first","model":"second"}"#,
        r#"{"model":null,"m\u006fdel":"same name"}"#,
        r#"{"generateContentRequest":{"model":"a","model":"b"}}"#,
        r#"{"generate_content_request":{},"generateContentRequest":{}}"#,
        r#"{"model":"m","metadata":{},"metadata":{}}"#,
        r#"{"data":[{"tool":"a","tool":"b"}]}"#,
        r#"{"metadata":{"field":"\ud800"}}"#,
        r#"{"model":"x"}{"model":"y"}"#,
        r#"{"input":["private",]}"#,
        "null",
        "[]",
        "{",
        "",
    ] {
        for stage in [Stage::Store, Stage::Metadata] {
            assert!(apply(stage, &sample(stage, "responses", bad.as_bytes())).is_none());
        }
    }
    let mut truncated = br#"{"x":"value"}"#.to_vec();
    truncated[7] = 0xff;
    assert!(!payload::object(&truncated));
}

#[test]
fn filters_require_the_local_private_contract_and_a_matching_application() {
    let st = Stage::Metadata;
    let c = sample(st, "responses", b"{}");
    for bad in [
        Call {
            node: "peer".into(),
            ..c.clone()
        },
        Call {
            node: String::new(),
            local_node: String::new(),
            ..c.clone()
        },
        Call {
            instance: "other".into(),
            ..c.clone()
        },
        Call {
            capability: "gateway.filter.event".into(),
            ..c.clone()
        },
        Call {
            phase: Phase::Preview,
            ..c.clone()
        },
        Call {
            phase: Phase::Apply,
            ..c.clone()
        },
        Call {
            preview: Some(json!({})),
            ..c.clone()
        },
        Call {
            app: "agy".into(),
            ..c.clone()
        },
        Call {
            app: "unknown".into(),
            ..c.clone()
        },
        Call {
            app: "codex".into(),
            ..sample(st, "gemini", b"{}")
        },
    ] {
        assert!(apply(st, &bad).is_none());
    }
    for (name, value) in [
        ("version", json!(2)),
        ("version", json!("1")),
        ("protocol", json!("unknown")),
        ("body", json!("bad:encoding")),
        ("body", json!(null)),
        ("extra", json!("private")),
    ] {
        let mut bad = c.clone();
        bad.input[name] = value;
        assert!(apply(st, &bad).is_none());
    }
}

#[test]
fn complete_event_blocks_handle_comments_done_and_multiline_data() {
    for nl in ["\n", "\r\n", "\r"] {
        assert!(event::allow(nl.as_bytes()));
        let block = [
            ": heartbeat",
            "event: delta",
            "id: 7",
            "retry: 200",
            "data:{",
            "data: \"id\":1",
            ": inside the event",
            "data: }",
            "",
            "",
        ]
        .join(nl);
        for protocol in ["chat", "responses", "anthropic", "gemini"] {
            let call = sample(Stage::Events, protocol, block.as_bytes());
            assert_eq!(
                apply(Stage::Events, &call),
                Some(json!({"version":1,"allow":true}))
            );
        }
        for line in [
            ":keepalive",
            "data: [DONE]",
            "data:{\"n\":2}",
            "retry: 250",
            "id:",
        ] {
            assert!(event::allow(format!("{line}{nl}{nl}").as_bytes()));
        }
    }
    assert!(event::allow(
        "\u{feff}:comment\r\ndata: {\"text\":\"示例\"}\r\n\n".as_bytes()
    ));
}

#[test]
fn an_invalid_event_can_only_stop_the_stream() {
    for raw in [
        "",
        "\n\n",
        "data: {}\n",
        "data: {}\r\n",
        "data: {}",
        "data: {}\n\ndata: [DONE]\n\n",
        "data: {}\n\nmore",
        "event: start\n\n",
        "data: [DONE] extra\n\n",
        "data: [DO\ndata: NE]\n\n",
        "data: {\ndata: \n\n",
        "data: {\"text\":\"split\ndata: here\"}\n\n",
        "id: x\0y\ndata: {}\n\n",
        "retry: later\n\n",
        "data: {} \ndata: {}\n\n",
        "data: {\"model\":1,\"model\":2}\r\r",
        "data: not-json\n\n",
        "data: []\n\n",
        "data: true\n\n",
        "extension: unknown\ndata: {}\n\n",
        "data:\n\n",
    ] {
        let c = sample(Stage::Events, "chat", raw.as_bytes());
        assert_eq!(
            apply(Stage::Events, &c),
            Some(json!({"version":1,"allow":false}))
        );
    }
    assert!(!event::allow(b"data: {\"value\":\"\xff\"}\r\r"));
}

#[test]
fn enforce_limits_after_decoding_as_well_as_after_editing() {
    let mut event = b":".to_vec();
    event.resize(EVENT_LIMIT - 2, b'x');
    event.extend_from_slice(b"\n\n");
    let mut body = br#"{"value":""#.to_vec();
    body.resize(REQUEST_LIMIT - 2, b'x');
    body.extend_from_slice(br#""}"#);
    assert!(apply(Stage::Store, &sample(Stage::Store, "chat", &body)).is_none());
    for (stage, mut bytes) in [(Stage::Metadata, body), (Stage::Events, event)] {
        assert_eq!(bytes.len(), stage.limit());
        assert!(apply(stage, &sample(stage, "chat", &bytes)).is_some());
        for _ in 0..3 {
            bytes.insert(1, b' ');
            assert!(apply(stage, &sample(stage, "chat", &bytes)).is_none());
        }
    }
}
