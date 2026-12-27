//! Compare the host entry point against a real v1 program, not a second
//! invocation of the pure function. CI may supply the frozen R01 directory.
use agentdrome_plugin_sdk::Call;
use agentdrome_routing::{fixed, fixed_manifest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn reference() -> PathBuf {
    const NAME: &str = "agentdrome-routing-fixed";
    let Some(root) = env::var_os("AGENTDROME_BASELINE_DIR") else {
        return env!("CARGO_BIN_EXE_agentdrome-routing-fixed").into();
    };
    let program = PathBuf::from(root).join(NAME);
    let inventory: Value =
        serde_json::from_str(include_str!("../../../docs/v0.3/baseline-inventory.json")).unwrap();
    let hash = Sha256::digest(fs::read(&program).unwrap());
    assert_eq!(format!("{hash:x}"), inventory["programs"][NAME]["sha256"]);
    program
}

fn process(program: &Path, method: &str, params: Value) -> Value {
    let mut child = Command::new(program)
        .env_clear()
        .env("AGENTDROME_HOST", program)
        .env("AGENTDROME_HOME", "unused")
        .env("AGENTDROME_PLUGIN_DATA", "unused")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let frame = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
    writeln!(child.stdin.take().unwrap(), "{frame}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["id"], 7);
    reply
}

fn call(input: Value) -> Call {
    serde_json::from_value(json!({
        "node":"local","local_node":"local","instance":"default","app":"codex",
        "capability":"routing.compare","phase":"query","input":input
    }))
    .unwrap()
}

fn compare(program: &Path, input: Value) -> Value {
    let mut req = call(input);
    let comparison = fixed(&req).unwrap();
    assert_eq!(comparison, process(program, "invoke", json!(req))["result"]);
    assert_eq!(comparison["network"], false);
    assert_eq!(comparison["policies"].as_array().unwrap().len(), 3);
    req.capability = "routing.select".into();
    let selected = fixed(&req).unwrap();
    assert_eq!(selected, process(program, "invoke", json!(req))["result"]);
    assert_eq!(selected, comparison["policies"][0]);
    comparison
}

fn full() -> Value {
    let mut input = json!({
        "now": i64::MAX, "version":1, "protocol":"responses", "model":"x".repeat(160),
        "session_hash":"f".repeat(64), "allow_retry":true, "attempts":[],
        "candidates":[], "authorized":[]
    });
    for n in 1..=32 {
        let id = format!("10000000-0000-4000-a000-{n:012}");
        input["authorized"].as_array_mut().unwrap().push(json!({
            "id":id, "revision":u64::MAX
        }));
        input["candidates"].as_array_mut().unwrap().push(json!({
            "id":id, "revision":u64::MAX, "model":"x".repeat(160), "protocol":"responses",
            "health":"healthy", "weight":1000, "quota_percent":0.125,
            "failures":u32::MAX, "last_failure_at":i64::MAX-60
        }));
    }
    input["fixed"] = input["authorized"][31]["id"].clone();
    input["request_id"] = input["fixed"].clone();
    input["preferred"] = input["authorized"][0].clone();
    input
}

#[test]
fn manifest_and_offline_plans_match_v1_including_at_capacity() {
    let binary = reference();
    let current = json!(fixed_manifest());
    let standalone = Path::new(env!("CARGO_BIN_EXE_agentdrome-routing-fixed"));
    assert_eq!(current["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        current,
        process(standalone, "manifest", json!({}))["result"]
    );
    if env::var_os("AGENTDROME_BASELINE_DIR").is_some() {
        // The R01 executable is digest-pinned in reference(). Only its own
        // release version differs. Keep the full capability schemas identical.
        let mut frozen = process(&binary, "manifest", json!({}));
        assert_eq!(frozen["result"]["version"], "0.2.1");
        frozen["result"]["version"] = current["version"].clone();
        assert_eq!(current, frozen["result"]);
    }
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../tests/framework/v03/baseline_vectors.json"
    ))
    .unwrap();
    let demo = &vectors["routing.compare"];
    assert_eq!(compare(&binary, demo["input"].clone()), demo["expected"]);

    let mut input = full();
    let result = compare(&binary, input.clone());
    for plan in result["policies"].as_array().unwrap() {
        let count = |k: &str| plan[k].as_array().unwrap().len();
        assert_eq!(count("candidates") + count("excluded"), 32);
    }
    for i in 0..32 {
        let grant = &input["authorized"][i];
        let attempt = json!({
            "id": grant["id"], "revision": grant["revision"], "state":"unsubmitted",
            "stream_started":false, "possibly_billed":false
        });
        input["attempts"].as_array_mut().unwrap().push(attempt);
    }
    let result = compare(&binary, input.clone());
    assert_eq!(result["policies"][0]["reason"], "fixed_no_retry");
    for field in ["attempts", "candidates", "authorized"] {
        let mut over = input.clone();
        over[field]
            .as_array_mut()
            .unwrap()
            .push(input[field][0].clone());
        assert_eq!(
            fixed(&call(over)).unwrap_err().to_string(),
            "invalid routing set size"
        );
    }
}

#[test]
fn malformed_or_unbounded_evidence_is_rejected_without_echoing_values() {
    let req = call(full());
    for (path, invalid) in [
        ("/model", json!("private".repeat(100_000))),
        ("/candidates/1/model", json!("x".repeat(161))),
        ("/preferred/id", json!({"private":{"more":{"values":[]}}})),
        ("/authorized/0", json!([1, 2])),
        ("/session_hash", json!(["private"])),
    ] {
        let mut altered = req.clone();
        *altered.input.pointer_mut(path).unwrap() = invalid;
        assert_eq!(
            fixed(&altered).unwrap_err().to_string(),
            "invalid routing request"
        );
    }
    for (field, value) in [
        ("phase", "apply"),
        ("node", "peer"),
        ("node", ""),
        ("local_node", ""),
        ("instance", "other"),
        ("app", "agy"),
        ("capability", "unknown"),
    ] {
        let mut altered = json!(req);
        altered[field] = json!(value);
        assert!(fixed(&serde_json::from_value(altered).unwrap()).is_err());
    }
}
