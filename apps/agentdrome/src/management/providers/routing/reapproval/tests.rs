use super::*;

fn route() -> Value {
    json!({"app":"codex","generation":Uuid::new_v4(),"provider_id":Uuid::new_v4(),"provider_revision":3,
        "account_id":Uuid::new_v4(),"account_revision":2,"model":"demo","base_url":"https://fixture.invalid",
        "adapter":{"id":"gateway","version":"0.2.1","digest":null},"protocol":"responses",
        "filters":[{"stage":"request","id":"transform","version":"1","digest":"a".repeat(64),"timeout_ms":2000,"on_error":"stop"}]})
}

fn multi() -> Value {
    let mut base = route();
    let mut following = base.clone();
    following["provider_id"] = json!(Uuid::new_v4());
    base["routing"] = json!({"selector":{"id":"routing-fixed","version":"0.2.1","digest":null},
        "allow_retry":false,"weight":7,"alternatives":[{"weight":3,"route":following}]});
    base
}

fn prepare_test(before: Value) -> Outcome<(Value, Value)> {
    proposal(&before, decode(before["generation"].clone())?, "0.3.0")
}

#[test]
fn renewal_preserves_the_filter_and_does_not_copy_browser_choices() {
    let before = route();
    let (args, expected) = prepare_test(before.clone()).unwrap();
    assert_eq!(
        args,
        json!({"provider_id":before["provider_id"],"enabled":true,
        "filters":[{"stage":"request","id":"transform"}]})
    );
    assert_eq!(expected["filters"], before["filters"]);
    assert!(expected.get("generation").is_none());
    assert_eq!(expected["adapter"]["version"], "0.3.0");
    let forged = json!({"generation":before["generation"],"filters":[]});
    assert!(decode::<Generation>(forged).is_err());
    assert!(proposal(&before, Uuid::new_v4(), "0.3.0").is_err());
    assert!(prepare_test(expected).is_err());
}

#[test]
fn no_silent_replacement_of_pinned_adapters_and_nested_filters() {
    for (pointer, change) in [
        ("/adapter/digest", json!("a".repeat(64))),
        ("/adapter/id", json!("external")),
        ("/adapter/version", json!("0.3.0")),
        ("/filters", json!([])),
        ("/filters/0/stage", json!("unknown")),
    ] {
        let mut before = route();
        *before.pointer_mut(pointer).unwrap() = change;
        assert!(prepare_test(before).is_err(), "{pointer}");
    }
    for (pointer, change) in [
        ("/routing/allow_retry", json!(true)),
        ("/routing/selector/digest", json!("a".repeat(64))),
        (
            "/routing/alternatives/0/route/generation",
            json!(Uuid::new_v4()),
        ),
        ("/routing/alternatives/0/route/filters", json!([])),
        (
            "/routing/alternatives/0/route/adapter/version",
            json!("0.1.0"),
        ),
    ] {
        let mut before = multi();
        *before.pointer_mut(pointer).unwrap() = change;
        assert!(prepare_test(before).is_err(), "{pointer}");
    }
}

#[test]
fn gateway_and_linked_selector_move_together_without_touching_external_versions() {
    let mut before = multi();
    let (args, after) = prepare_test(before.clone()).unwrap();
    assert_eq!(args["weight"], 7);
    assert_eq!(args["alternatives"][0]["weight"], 3);
    assert_eq!(args["allow_retry"], false);
    assert_eq!(after["routing"]["selector"]["version"], "0.3.0");
    let next = &after["routing"]["alternatives"][0]["route"];
    assert!(next.get("generation").is_none());
    assert_eq!(next["adapter"], after["adapter"]);
    assert_eq!(next["filters"], before["filters"]);
    before["routing"]["selector"] =
        json!({"id":"routing-ordered","version":"0.2.1","digest":"c".repeat(64)});
    before["routing"]["allow_retry"] = json!(true);
    let (args, after) = prepare_test(before.clone()).unwrap();
    assert_eq!(args["allow_retry"], true);
    assert_eq!(after["routing"]["selector"], before["routing"]["selector"]);
}

#[test]
fn only_upgrade_a_supported_canonical_gateway_version() {
    for version in [
        "0.1.9", "0.02.1", "0.2", "0.2.1 ", "0.2.1-rc", "0.3.0", "0.4.0", "1.0.0",
    ] {
        let mut before = route();
        before["adapter"]["version"] = json!(version);
        assert!(prepare_test(before).is_err(), "{version}");
    }
    for version in ["0.2.0", "0.2.1", "0.2.10"] {
        let mut before = route();
        before["adapter"]["version"] = json!(version);
        assert!(prepare_test(before).is_ok(), "{version}");
    }
}

#[test]
fn reviewed_route_includes_every_revision_pin_and_nested_choice() {
    let before = multi();
    let (_, after) = prepare_test(before.clone()).unwrap();
    let preview = json!({"app":"codex","before":before,"after":after,"enabled":true});
    verify(&before, &after, &preview).unwrap();
    for (pointer, change) in [
        ("/app", json!("agy")),
        ("/enabled", json!(false)),
        ("/before/generation", json!(Uuid::new_v4())),
        ("/after/app", json!("agy")),
        ("/after/provider_revision", json!(4)),
        ("/after/account_revision", json!(3)),
        ("/after/filters/0/version", json!("2")),
        ("/after/filters/0/digest", json!("b".repeat(64))),
        ("/after/routing/weight", json!(1)),
        ("/after/routing/allow_retry", json!(true)),
        ("/after/routing/selector/id", json!("other")),
        ("/after/routing/alternatives/0/weight", json!(5)),
        (
            "/after/routing/alternatives/0/route/provider_id",
            json!(Uuid::new_v4()),
        ),
        ("/after/routing/alternatives/0/route/filters", json!([])),
    ] {
        let mut plan = preview.clone();
        *plan.pointer_mut(pointer).unwrap() = change;
        assert!(verify(&before, &after, &plan).is_err(), "{pointer}");
    }
}
