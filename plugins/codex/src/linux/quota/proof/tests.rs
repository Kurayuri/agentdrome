use super::*;
use std::{collections::VecDeque, fs, os::unix::fs::PermissionsExt};

#[derive(Default)]
struct Mock {
    replies: VecDeque<(&'static str, Value)>,
}

impl Rpc for Mock {
    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let (expected, reply) = self.replies.pop_front().expect("unexpected method");
        assert_eq!(method, expected);
        match method {
            "account/read" => assert_eq!(params, json!({"refreshToken":false})),
            "config/read" => assert_eq!(params, json!({"includeLayers":true})),
            _ => panic!("unexpected method"),
        }
        Ok(reply)
    }
}

fn logged_in() -> Value {
    json!({"account":{"type":"chatgpt","email":"synthetic@example.invalid"},
        "requiresOpenaiAuth":true,"workspaceRouting":{"chatgptAccountId":"workspace"}})
}

fn binding() -> (tempfile::TempDir, local::Binding) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::set_permissions(home, fs::Permissions::from_mode(0o755)).unwrap();
    let file = home.join("auth.json");
    fs::write(&file, r#"{"tokens":{"account_id":"workspace"}}"#).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let local = local::Binding::read(home, "node").unwrap();
    (dir, local)
}

#[test]
fn two_consistent_runtime_samples_are_required() {
    let (dir, local) = binding();
    let home = dir.path();
    let config = json!({"config":{"model_provider":"openai"},"layers":[]});
    for (second, result) in [
        (logged_in(), Ok(())),
        (json!({"account":null}), Err("binding_changed")),
        (
            json!({"account":{"type":"chatgpt"},"workspaceRouting":{"chatgptAccountId":"other"}}),
            Err("binding_changed"),
        ),
    ] {
        let mut rpc = Mock {
            replies: [
                ("account/read", logged_in()),
                ("config/read", config.clone()),
                ("config/read", config.clone()),
                ("account/read", second),
            ]
            .into(),
        };
        assert_eq!(confirm(&mut rpc, "node", home, &local), result);
        assert!(rpc.replies.is_empty());
    }
    let mut rpc = Mock {
        replies: [
            ("account/read", logged_in()),
            ("config/read", config),
            (
                "config/read",
                json!({"config":{"model_provider":"changed"}}),
            ),
        ]
        .into(),
    };
    assert_eq!(
        confirm(&mut rpc, "node", home, &local),
        Err("binding_changed")
    );
}

#[test]
fn external_or_missing_identity_cannot_select_a_task() {
    let (dir, local) = binding();
    let home = dir.path();
    for (field, bad) in [
        ("account", json!({"type":"apiKey"})),
        ("account", json!({"type":"chatgptAuthTokens"})),
        ("account", Value::Null),
        ("requiresOpenaiAuth", json!(false)),
        ("requiresOpenaiAuth", Value::Null),
        ("workspaceRouting", json!({})),
        ("workspaceRouting", json!({"chatgptAccountId":"other"})),
    ] {
        let mut data = logged_in();
        data[field] = bad;
        let mut rpc = Mock {
            replies: [("account/read", data)].into(),
        };
        assert!(confirm(&mut rpc, "node", home, &local).is_err());
        assert!(rpc.replies.is_empty());
    }
}
