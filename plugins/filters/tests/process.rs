//! Exercise the same one-shot SDK framing as a host without a network,
//! production home or callback server.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const STORE: &str = env!("CARGO_BIN_EXE_agentdrome-filter-store");
const METADATA: &str = env!("CARGO_BIN_EXE_agentdrome-filter-metadata");
const EVENTS: &str = env!("CARGO_BIN_EXE_agentdrome-filter-events");

fn rpc(exe: &str, method: &str, params: Value) -> Value {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(exe)
        .current_dir(home.path())
        .env_clear()
        .env("AGENTDROME_HOME", home.path())
        .env("AGENTDROME_PLUGIN_DATA", home.path().join("unused"))
        .env("AGENTDROME_HOST", home.path().join("not-present"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    )
    .unwrap();
    drop(input);
    let reply = child.wait_with_output().unwrap();
    assert!(reply.status.success() && reply.stderr.is_empty());
    assert_eq!(reply.stdout.iter().filter(|&&b| b == b'\n').count(), 1);
    let frame: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(frame["id"], 1);
    assert!(frame.get("method").is_none());
    assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
    frame
}

fn invoke(capability: &str, input: Value) -> Value {
    json!({"capability":capability,"node":"desk","local_node":"desk","instance":"default",
        "phase":"query","role":"hub","app":"codex","input":input})
}

#[test]
fn each_binary_declares_only_one_private_content_reader() {
    for (exe, id, cap) in [
        (STORE, "filter-store", "gateway.filter.request"),
        (METADATA, "filter-metadata", "gateway.filter.privacy"),
        (EVENTS, "filter-events", "gateway.filter.event"),
    ] {
        let manifest = &rpc(exe, "manifest", json!({}))["result"];
        assert_eq!(manifest["id"], id);
        assert_eq!(manifest["requires"], json!([]));
        assert_eq!(manifest["permissions"], json!(["model-content"]));
        assert_eq!(manifest["instances"], json!(["default"]));
        assert_eq!(
            manifest["apps"],
            if exe == STORE {
                json!(["codex"])
            } else {
                json!(["codex", "agy"])
            }
        );
        assert_eq!(manifest["capabilities"].as_array().unwrap().len(), 1);
        let endpoint = &manifest["capabilities"][0];
        assert_eq!(endpoint["id"], cap);
        assert_eq!(endpoint["effect"], "read");
        assert_eq!(endpoint["visibility"], "private");
        assert_eq!(
            endpoint["input_schema"]["required"],
            json!(["version", "protocol", "body"])
        );
        assert_eq!(endpoint["input_schema"]["additionalProperties"], false);
        assert_eq!(endpoint["output_schema"]["additionalProperties"], false);
        assert_eq!(
            endpoint["output_schema"]["required"],
            if exe == EVENTS {
                json!(["version", "allow"])
            } else {
                json!(["version", "body"])
            }
        );
        let body = STANDARD.encode(br#"{"model":"private-A","model":"private-B"}"#);
        let params = invoke(
            cap,
            json!({"version":1,"protocol":"chat","body":body,"headers":"private-C"}),
        );
        let denied = rpc(exe, "invoke", params);
        assert_eq!(
            denied["error"]["message"],
            "网关过滤器拒绝了无效或不支持的输入"
        );
        assert!(!denied.to_string().contains("private"));
        assert!(!denied.to_string().contains(&body));
    }
}

#[test]
fn transform_then_redact_without_returning_originals_or_content_in_errors() {
    let body = STANDARD.encode(br#"{"model":"demo","metadata":{"trace":"private"},"messages":[]}"#);
    let first = rpc(
        STORE,
        "invoke",
        invoke(
            "gateway.filter.request",
            json!({"version":1,"protocol":"chat","body":body}),
        ),
    );
    let second = rpc(
        METADATA,
        "invoke",
        invoke(
            "gateway.filter.privacy",
            json!({"version":1,"protocol":"chat","body":first["result"]["body"]}),
        ),
    );
    let bytes = STANDARD
        .decode(second["result"]["body"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"model":"demo","store":false,"messages":[]})
    );
    assert_eq!(
        second,
        json!({"jsonrpc":"2.0","id":1,"result":{"version":1,"body":STANDARD.encode(bytes)}})
    );
    let mut failure = None;
    for malformed in [
        r#"{"private-A":false,}"#,
        r#"{"model":"private-B","model":"private-C"}"#,
    ] {
        let bad = rpc(
            METADATA,
            "invoke",
            invoke(
                "gateway.filter.privacy",
                json!({"version":1,"protocol":"responses","body":STANDARD.encode(malformed)}),
            ),
        );
        assert!(!bad.to_string().contains("private"));
        assert!(bad.get("result").is_none());
        assert_eq!(
            bad["error"]["message"],
            "网关过滤器拒绝了无效或不支持的输入"
        );
        if let Some(prior) = failure.replace(bad.clone()) {
            assert_eq!(bad, prior);
        }
    }
}

#[test]
fn event_filter_only_returns_a_decision() {
    for (event, allow) in [
        ("data: {\"value\":\"private\"}\r\r", true),
        ("data: private\n\n", false),
        (": private\r\n\r\n", true),
    ] {
        let params = invoke(
            "gateway.filter.event",
            json!({"version":1,"protocol":"responses","body":STANDARD.encode(event)}),
        );
        let result = rpc(EVENTS, "invoke", params);
        assert_eq!(
            result,
            json!({"jsonrpc":"2.0","id":1,"result":{"version":1,"allow":allow}})
        );
    }
}
