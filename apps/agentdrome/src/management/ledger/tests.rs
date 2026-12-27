use super::*;

#[test]
fn archive_names_cannot_select_paths_or_other_stores() {
    for name in [
        "",
        ".hidden",
        "ledger.db",
        "..",
        "../file",
        "/tmp/file",
        "a/b",
        "a\\b",
        "name.jsonl",
    ] {
        assert!(!valid_name(name));
    }
    assert!(valid_name("backup-main_04"));
    assert!(valid_name(&"m".repeat(64)));
    assert!(!valid_name(&"m".repeat(65)));
}

#[test]
fn public_delivery_view_excludes_cursors_batch_bodies_and_opaque_ids() {
    let data = json!({"diagnostics":{"items":[{"lane":"usage","pending":2,"node":"n",
        "last_error":"private","delivery_error":"private","destination":"private"}],
        "has_more":false},"usage":{"cursor":"private"},"batch":{"body":"private"}});
    let public = project::delivery(&data).unwrap();
    assert_eq!(public["items"][0]["pending"], 2);
    assert!(!public.to_string().contains("private"));
    let skipped = json!({"conflicts":[{"lane":"usage","id":17,"at":123,"position":1,"revision":2,
        "event":"private-event-id","original":"private","hub_id":"private"}],"has_more":false});
    let result = project::conflicts(&skipped).unwrap();
    assert_eq!(result["items"][0]["id"], 17);
    assert!(!result.to_string().contains("private"));
}

#[test]
fn exclusions_are_bounded_by_source_and_application_on_both_sides() {
    let stamp = "a".repeat(32);
    let evidence =
        json!({"node":"n","app":"codex","source":"session","id":"event","body":"private"});
    let mut data = json!({"stamp":stamp,"items":[{"reason":"covered_by_day","excluded":evidence,
        "witness":evidence}],"has_more":false});
    let checked = project::sources(&data, "codex", Some("n"), true).unwrap();
    assert_eq!(checked["items"][0]["reason"], "covered_by_day");
    assert!(!checked.to_string().contains("private"));
    assert!(project::sources(&data, "agy", Some("n"), true).is_err());
    data["items"][0]["witness"]["node"] = json!("other");
    assert!(project::sources(&data, "codex", None, true).is_err());
}

#[test]
fn old_instance_grants_never_authorize_mixed_instance_ledger_actions() {
    use crate::management::{authority::Delegation, contract::Scope};
    use std::collections::BTreeSet;

    let global = ACTIONS
        .iter()
        .map(|a| a.permission.to_owned())
        .collect::<BTreeSet<_>>();
    let legacy = ["default", "second"]
        .into_iter()
        .flat_map(|instance| {
            global
                .iter()
                .map(move |permission| format!("{permission}:codex:{instance}"))
        })
        .collect::<BTreeSet<_>>();
    // Loading an older persisted grant must still allow explicit removal or
    // replacement. No old app:instance item can imply a global permission.
    let stored = json!({"revision":2,"destination":"peer","scopes":legacy});
    let grant: Delegation = serde_json::from_value(stored).unwrap();
    assert!(authority::validate(&grant.scopes).is_err());
    let removed = grant
        .replace(grant.destination.clone(), BTreeSet::new())
        .unwrap();
    assert_eq!(removed.revision, 3);
    let approved = removed.replace(grant.destination.clone(), global).unwrap();
    assert_eq!(approved.revision, 4);
    for item in ACTIONS {
        assert_eq!(
            item.app_scoped,
            !matches!(
                item.id,
                "ledger.backup" | "ledger.backups" | "ledger.recover"
            )
        );
        assert!(!authority::visible(Some(&grant), item));
        for instance in ["default", "second"] {
            let scope = Scope {
                app: "codex".into(),
                instance: instance.into(),
            };
            assert!(!grant.permits(item, &scope));
            assert!(!removed.permits(item, &scope));
        }
        let scope = Scope::from_input(item, &json!({"app":"codex"})).unwrap();
        let app_only = grant.replace(
            grant.destination.clone(),
            [format!("{}:codex", item.permission)].into(),
        );
        if item.app_scoped {
            assert_eq!(scope.app, "codex");
            assert_eq!(scope.instance, "default");
            assert!(Scope::from_input(item, &json!({"app":"codex","instance":"second"})).is_err());
            let scoped = app_only.unwrap();
            assert!(scoped.permits(item, &scope));
            let other = Scope::from_input(item, &json!({"app":"agy"})).unwrap();
            assert!(!scoped.permits(item, &other));
        } else {
            assert!(app_only.is_err());
            assert!(scope.app.is_empty() && scope.instance.is_empty());
        }
        assert!(!grant.permits(item, &scope));
        assert!(approved.permits(item, &scope));
    }
}
