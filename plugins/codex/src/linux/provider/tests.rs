use super::*;
use std::collections::VecDeque;

struct Fake {
    replies: VecDeque<Value>,
    calls: Vec<(String, Value)>,
}
impl Rpc for Fake {
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.calls.push((method.into(), params));
        self.replies.pop_front().context("unplanned RPC")
    }
}
fn fake() -> Fake {
    Fake {
        replies: VecDeque::from([
            json!({"layers":[{"name":{"type":"user","file":"/fixture/config.toml"},"version":"revision1"}],"config":{}}),
            json!({"requirements":null}),
        ]),
        calls: vec![],
    }
}
fn prepare(rpc: &mut Fake, version: &str) -> Result<Plan> {
    let provider = Provider {
        id: "provider1".into(),
        app: "codex".into(),
        account_id: "fixture".into(),
        name: "Test".into(),
        protocol: "responses".into(),
        model: "x".into(),
        base_url: "https://example.invalid".into(),
        revision: 9,
    };
    Plan::prepare(
        rpc,
        &provider,
        Some(version),
        Path::new("/bin/agentdrome"),
        Path::new("/tests/private"),
    )
}

#[test]
fn versioned_write_uses_helper_and_checks_readback() {
    let mut rpc = fake();
    let plan = prepare(&mut rpc, "0.178.0").unwrap();
    let definition = &plan.edits[0]["value"];
    assert_eq!(
        definition["auth"]["args"],
        json!([
            "--home",
            "/tests/private",
            "credential",
            "--app",
            "codex",
            "--provider",
            "provider1",
            "--revision",
            "9"
        ])
    );
    assert!(definition.get("experimental_bearer_token").is_none());
    rpc.replies.push_back(json!({"status":"ok"}));
    rpc.replies.push_back(json!({"config":{"model":"x","model_provider":plan.alias,"model_providers":{(plan.alias.clone()):definition}}}));
    plan.apply(&mut rpc).unwrap();
    assert_eq!(rpc.calls[2].0, "config/batchWrite");
    assert_eq!(rpc.calls[2].1["expectedVersion"], "revision1");
    assert_eq!(rpc.calls[3].0, "config/read");
}

#[test]
fn incompatible_or_restricted_servers_never_get_a_write() {
    let mut rpc = fake();
    assert!(prepare(&mut rpc, "0.117.0").is_err());
    rpc.replies[1] = json!({"requirements":{"allowed_login_methods":["chatgpt"]}});
    assert!(prepare(&mut rpc, "0.178.0").is_err());
    assert!(
        rpc.calls
            .iter()
            .all(|(method, _)| method.ends_with("/read"))
    );
}

#[test]
fn uncertainty_is_not_retried() {
    let mut rpc = fake();
    let plan = prepare(&mut rpc, "0.178.0").unwrap();
    rpc.replies.push_back(json!({"status":"ok"}));
    rpc.replies
        .push_back(json!({"config":{"model":"wrong","secret":"never-log"}}));
    assert!(
        !plan
            .apply(&mut rpc)
            .unwrap_err()
            .to_string()
            .contains("never-log")
    );
    assert_eq!(
        rpc.calls
            .iter()
            .filter(|(name, _)| name == "config/batchWrite")
            .count(),
        1
    );
}
