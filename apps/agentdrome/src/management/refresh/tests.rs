use super::*;

fn target() -> Value {
    json!({"app":"agy","node":"node","id":"native:current","revision":"a".repeat(64),
        "status":"ready","available":true,"kind":"native","capability":"quota.native",
        "custody":"local","login_status":"authenticated","private_key":"not-for-the-browser",
        "base_url":"https://not-for-the-browser.invalid/"})
}

#[test]
fn directory_rejects_cross_target_records_and_does_not_forward_unknown_fields() {
    let row = target();
    let list = json!({"targets":[row]});
    let public = report::directory(&list, "node", "agy").unwrap();
    assert_eq!(public[0]["revision"], row["revision"]);
    assert!(!json!(public).to_string().contains("not-for-the-browser"));
    assert!(report::directory(&list, "other", "agy").is_err());
    assert!(report::directory(&list, "node", "codex").is_err());
    assert!(report::directory(&json!({"targets":[row,row]}), "node", "agy").is_err());
}

#[test]
fn historical_success_keeps_its_own_time_even_after_a_failure() {
    let scope = json!({"node":"node","app":"agy","offset":0});
    let mut page = json!({"items":[{"node":"node","app":"agy","at":200,"provider":"native",
        "target_v2":target(),"status":"rate_limited","last_success_at":140,
        "metrics":[{"key":"w","label":"Week","percent":0.0}],
        "detail":"not-for-the-browser"}],"total":1,"has_more":false});
    let data = report::page(&page, &scope, false).unwrap();
    let item = &data["items"][0];
    assert_eq!(item["at"], 200);
    assert_eq!(item["last_success_at"], 140);
    assert_eq!(item["status"], "rate_limited");
    assert_eq!(item["metrics"][0]["percent"], 0.0);
    assert!(!data.to_string().contains("not-for-the-browser"));
    page["items"][0]["last_success_at"] = Value::Null;
    assert!(report::page(&page, &scope, false).is_err());
    page["items"][0]["metrics"] = json!([]);
    let data = report::page(&page, &scope, false).unwrap();
    assert_eq!(data["items"][0]["metrics"], json!([]));
    page["items"][0]["node"] = json!("other");
    assert!(report::page(&page, &scope, false).is_err());
}

#[test]
fn measurement_and_batch_receipts_must_match_every_approved_binding() {
    let target = target();
    let reference = report::reference(&target).unwrap();
    let sample = json!({"id":"sample","app":"agy","provider":"native","at":100,"target_v2":reference,
        "status":"rate_limited","metrics":[]});
    let receipt = report::measurement(sample.clone(), "agy", &target).unwrap();
    assert_eq!(receipt["recorded"], false);
    let mut other = target.clone();
    other["revision"] = json!("b".repeat(64));
    assert!(report::measurement(sample, "agy", &other).is_err());
    let approved = json!({"targets":[target]});
    let mut result = json!({"app":"agy","pending":2,"status":"failed",
        "results":[{"id":"native:current","revision":"a".repeat(64),"status":"rate_limited",
            "recorded":true,"retry_at":123,"error":"not-for-the-browser"}]});
    let receipt = report::batch(&result, "agy", &approved).unwrap();
    assert_eq!(receipt["results"][0]["recorded"], true);
    assert_eq!(receipt["results"][0]["retry_at"], 123);
    assert!(!receipt.to_string().contains("not-for-the-browser"));
    result["results"][0] = other;
    assert!(report::batch(&result, "agy", &approved).is_err());
    result["results"] = json!([]);
    assert!(report::batch(&result, "agy", &approved).is_err());
}

#[test]
fn queue_state_omits_diagnostics_cursors_and_private_content() {
    let health = report::health(&json!({"pending":4,"paused":0,"last_error":"private",
        "usage":{"last_error":"private","cursor":{"path":"private"},"last_success":2,
        "remaining":"private","checkpoint":{"adapter":"private"}}}));
    assert_eq!(health["pending"], 4);
    assert_eq!(health["usage"]["failed"], true);
    assert_eq!(health["usage"]["last_success"], 2);
    assert!(!health.to_string().contains("private"));
}

#[test]
fn profile_wide_collection_requires_explicit_grants_for_each_effect() {
    use crate::management::{authority::Delegation, contract::Scope};
    for action in ACTIONS {
        assert!(action.app_scoped);
        assert!(Scope::from_input(action, &json!({"app":"agy","instance":"second"})).is_err());
        let permission = action.permission;
        for instance in ["default", "second"] {
            let scope = Scope {
                app: "agy".into(),
                instance: instance.into(),
            };
            let legacy = Delegation {
                scopes: [format!("{permission}:agy:{instance}")].into(),
                ..Default::default()
            };
            assert!(authority::validate(&legacy.scopes).is_err());
            assert!(!authority::visible(Some(&legacy), action));
            assert!(!legacy.permits(action, &scope));
            let explicit = legacy
                .replace(Some("peer".into()), [permission.into()].into())
                .unwrap();
            let request = Scope::from_input(action, &json!({"app":"agy"})).unwrap();
            assert!(explicit.permits(action, &request));
            let scoped = legacy
                .replace(Some("peer".into()), [format!("{permission}:agy")].into())
                .unwrap();
            assert!(scoped.permits(action, &request));
            let other_app = Scope::from_input(action, &json!({"app":"codex"})).unwrap();
            assert!(!scoped.permits(action, &other_app));
            for other in ACTIONS.iter().filter(|item| item.permission != permission) {
                assert!(!explicit.permits(other, &request));
            }
        }
    }
    for bad in ["", "*", "../other", "codex:default"] {
        assert!(Scope::from_input(&READ, &json!({"app":bad})).is_err());
    }
}
