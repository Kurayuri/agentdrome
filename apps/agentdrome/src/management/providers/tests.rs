use super::*;
use crate::management::{authority::Delegation, contract::Scope};
use std::collections::BTreeSet;

#[test]
fn provider_permissions_are_narrow_scoped_and_deny_writes_by_default() {
    let mut unique = BTreeSet::new();
    let codex = Scope {
        app: "codex".into(),
        instance: "default".into(),
    };
    let other = Scope {
        app: "agy".into(),
        instance: "default".into(),
    };
    let grant = Delegation {
        scopes: BTreeSet::from(["providers.read:codex".into()]),
        ..Default::default()
    };
    for action in ACTIONS {
        assert!(unique.insert(action.id));
        let launch = action.id == "providers.start";
        assert_eq!(action.scoped, launch);
        assert_eq!(action.app_scoped, !launch);
        let old = Delegation {
            scopes: BTreeSet::from([format!("{}:codex:default", action.permission)]),
            ..Default::default()
        };
        assert_eq!(old.permits(action, &codex), launch);
        if !launch {
            assert!(
                Scope::from_input(action, &json!({"app":"codex","instance":"desktop"})).is_err()
            );
        }
        assert_eq!(grant.permits(action, &codex), action.query());
        assert!(!grant.permits(action, &other));
        assert!(action.query() || action.risk == Risk::Privileged);
        assert_eq!(
            action.permission == "providers.network",
            matches!(action.id, "providers.probe" | "providers.discover")
        );
    }
}

#[test]
fn destination_is_public_and_pinned_to_the_protocol() {
    let endpoint = credential::address;
    assert_eq!(
        endpoint("codex", "responses", "https://EXAMPLE.invalid/v1/").unwrap(),
        "https://example.invalid/v1"
    );
    assert!(endpoint("agy", "gemini", "http://127.0.0.1:31337").is_ok());
    assert!(endpoint("agy", "responses", "https://example.invalid").is_err());
    for invalid in [
        "file:///private",
        "http://example.invalid",
        "https://user:pass@example.invalid",
        "https://example.invalid#secret",
        "https://example.invalid?token=private",
        "https://127.0.0.1/\nunsafe",
        "http://127.0.0.1.example.invalid",
    ] {
        assert!(endpoint("codex", "responses", invalid).is_err());
    }
}

#[test]
fn caller_and_provider_projection_cannot_echo_request_data() {
    let projection = routing::rule(&json!({
        "caller":"sample","revision":2,"daily_budget":20,"used":5,
        "ticket":"hidden","input":"hidden","api_key":"hidden"
    }));
    assert_eq!(
        projection,
        json!({"caller":"sample","revision":2,"daily_budget":20})
    );
}
