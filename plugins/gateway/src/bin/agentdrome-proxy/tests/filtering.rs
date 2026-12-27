use super::*;

const REQUEST: &str = "gateway.filter.request";
const PRIVACY: &str = "gateway.filter.privacy";
const EVENT: &str = "gateway.filter.event";

pub(super) fn install(ctx: &mut Mock) -> Value {
    let mut choices = vec![];
    for (cap, id) in [
        (REQUEST, "filter-store"),
        (PRIVACY, "filter-private"),
        (EVENT, "filter-event"),
    ] {
        ctx.deps[cap] = json!({"id":id,"version":"1.2.3","digest":"c".repeat(64),
            "effect":"read","bound":true,"permissions":["model-content"],"grants":[],"requires":[]});
        choices.push(json!({"id":id,"stage":cap.rsplit('.').next().unwrap()}));
    }
    json!(choices)
}

fn status(ctx: &mut Mock, db: &Connection) -> Value {
    invoke(ctx, &request("proxy.status", json!({})), db, 1).unwrap()
}

#[test]
fn default_off_and_only_explicit_verified_readers_are_offered() {
    let (mut ctx, db) = setup();
    let choices = install(&mut ctx);
    let pins = status(&mut ctx, &db)["available_filters"].clone();
    assert_eq!(pins.as_array().unwrap().len(), 3);
    assert_eq!(
        pins[0],
        json!({"stage":"request","id":"filter-store","version":"1.2.3",
        "digest":"c".repeat(64),"timeout_ms":2000,"on_error":"stop"})
    );
    assert_eq!(filters::available(&ctx, "agy").len(), 2);
    let route = apply(&mut ctx, &db, config());
    assert!(route.get("filters").is_none());
    let mut input = config();
    input["filters"] = choices;
    let configure = request("proxy.configure", input);
    let enabled = ctx.deps[PRIVACY].clone();
    for (key, value) in [
        ("bound", json!(false)),
        ("permissions", json!([])),
        ("effect", json!("write")),
        ("permissions", json!(["model-content", "network"])),
        ("requires", json!(["provider.get"])),
        ("grants", json!(["proxy.resolve"])),
        ("digest", json!("missing")),
        ("digest", json!("A".repeat(64))),
        ("version", json!("")),
        ("id", json!("not a plugin")),
    ] {
        ctx.deps[PRIVACY][key] = value;
        let current = status(&mut ctx, &db);
        assert_eq!(current["available_filters"].as_array().unwrap().len(), 2);
        assert_eq!(current["ready"], true);
        assert!(invoke(&mut ctx, &configure, &db, 1).is_err());
        ctx.deps[PRIVACY] = enabled.clone();
    }
    for key in [
        "requires",
        "grants",
        "permissions",
        "effect",
        "bound",
        "digest",
    ] {
        ctx.deps[PRIVACY].as_object_mut().unwrap().remove(key);
        assert!(invoke(&mut ctx, &configure, &db, 1).is_err());
        ctx.deps[PRIVACY] = enabled.clone();
    }
    assert!(ctx.calls.is_empty());
}

#[test]
fn consent_is_per_stage_ordered_and_requires_the_builtin_adapter() {
    let (mut ctx, db) = setup();
    let f = install(&mut ctx);
    let input = |filters: Value| {
        request(
            "proxy.configure",
            json!({"enabled":true,"provider_id":ONE,"filters":filters}),
        )
    };
    for value in [
        json!([f[1], f[0]]),
        json!([f[1], f[1]]),
        json!([f[0], f[1], f[2], f[2]]),
        json!([{"stage":"privacy"}]),
        json!([{"stage":"request","id":"another"}]),
        json!([{"stage":"request","id":"filter-store","timeout_ms":0}]),
        Value::Null,
    ] {
        assert!(invoke(&mut ctx, &input(value), &db, 1).is_err());
    }
    ctx.deps[EVENT]["id"] = f[0]["id"].clone();
    assert!(
        invoke(
            &mut ctx,
            &input(json!([f[0],{"stage":"event","id":"filter-store"}])),
            &db,
            1
        )
        .is_err()
    );
    install(&mut ctx);
    let selected = input(json!([f[0], f[2]]));
    assert!(invoke(&mut ctx, &selected, &db, 1).is_ok());
    let local = ctx.deps["gateway.local.responses"].clone();
    for id in ["other-gateway", "gateway"] {
        ctx.deps["gateway.local.responses"]["id"] = json!(id);
        ctx.deps["gateway.local.responses"]["digest"] = json!("b".repeat(64));
        ctx.deps["gateway.local.responses"]["bound"] = json!(true);
        assert!(invoke(&mut ctx, &selected, &db, 1).is_err());
        assert!(invoke(&mut ctx, &input(json!([])), &db, 1).is_ok());
    }
    ctx.deps["gateway.local.anthropic"] = local.clone();
    ctx.profiles.get_mut(ONE).unwrap()["protocol"] = json!("anthropic");
    assert!(invoke(&mut ctx, &selected, &db, 1).is_err());
    assert!(invoke(&mut ctx, &input(json!([f[1], f[2]])), &db, 1).is_ok());
    ctx.deps["gateway.local.chat"] = local;
    ctx.profiles.get_mut(ONE).unwrap()["protocol"] = json!("chat");
    let route = apply(&mut ctx, &db, selected.input);
    assert_eq!(route["filters"][1]["stage"], "event");
    assert_eq!(status(&mut ctx, &db)["ready"], true);
}

#[test]
fn all_pins_follow_primary_alternatives_and_attempts_but_never_reach_the_selector() {
    let (mut ctx, db) = setup();
    let mut input = config();
    input["filters"] = install(&mut ctx);
    let mut preview = request("proxy.configure", input.clone());
    let report = invoke(&mut ctx, &preview, &db, 2).unwrap();
    let pins = report["after"]["filters"].clone();
    assert!(report["message"].as_str().unwrap().contains("原文"));
    for a in report["after"]["routing"]["alternatives"]
        .as_array()
        .unwrap()
    {
        assert_eq!(a["route"]["filters"], pins);
        assert!(a["route"].get("generation").is_none());
    }
    preview.preview = Some(report);
    preview.phase = Phase::Apply;
    ctx.deps[EVENT]["digest"] = json!("d".repeat(64));
    assert!(invoke(&mut ctx, &preview, &db, 3).is_err());
    ctx.deps[EVENT]["digest"] = json!("c".repeat(64));
    let route = apply(&mut ctx, &db, input);
    assert_eq!(status(&mut ctx, &db)["route"]["filters"], pins);
    let resolve = request(
        "proxy.resolve",
        json!({"generation":route["generation"],"provider_id":TWO}),
    );
    assert_eq!(invoke(&mut ctx, &resolve, &db, 4).unwrap()["filters"], pins);
    let send = dispatch(&route);
    assert_eq!(
        invoke(&mut ctx, &send, &db, 4).unwrap()["route"]["filters"],
        pins
    );
    invoke(&mut ctx, &finish(&send, "unsubmitted"), &db, 4).unwrap();
    let retry = next(&send);
    let picked = invoke(&mut ctx, &retry, &db, 5).unwrap();
    assert_eq!(picked["route"]["provider_id"], TWO);
    assert_eq!(picked["route"]["filters"], pins);
    assert!(!json!(ctx.calls).to_string().contains("filter"));
    for (key, value) in [
        ("version", json!("2")),
        ("digest", json!("e".repeat(64))),
        ("id", json!("another")),
        ("bound", json!(false)),
    ] {
        let old = ctx.deps[EVENT][key].clone();
        ctx.deps[EVENT][key] = value;
        assert_eq!(status(&mut ctx, &db)["ready"], false);
        assert!(invoke(&mut ctx, &resolve, &db, 6).is_err());
        assert_eq!(
            invoke(&mut ctx, &dispatch(&route), &db, 6).unwrap()["decision"],
            "stop"
        );
        ctx.deps[EVENT][key] = old;
    }
    ctx.deps.as_object_mut().unwrap().remove(PRIVACY);
    assert_eq!(status(&mut ctx, &db)["ready"], false);
}

#[test]
fn failed_steps_are_local_denials_and_cannot_change_the_health_or_retry_state() {
    let (mut ctx, db) = setup();
    let mut input = config();
    let f = install(&mut ctx);
    input["filters"] = json!([f[1], f[2]]);
    let route = apply(&mut ctx, &db, input);
    let send = dispatch(&route);
    invoke(&mut ctx, &send, &db, 5).unwrap();
    let mut completion = finish(&send, "rejected");
    for invalid in [json!("request"), json!("other"), json!(false)] {
        completion.input["filter_failure"] = invalid;
        assert!(invoke(&mut ctx, &completion, &db, 6).is_err());
    }
    completion.input["filter_failure"] = json!("privacy");
    let ack = invoke(&mut ctx, &completion, &db, 7).unwrap();
    assert_eq!(
        invoke(&mut ctx, &next(&send), &db, 8).unwrap()["reason"],
        "retry_unsafe"
    );
    assert_eq!(status(&mut ctx, &db)["candidates"][0]["failures"], 0);
    ctx.deps[PRIVACY]["version"] = json!("new");
    apply(&mut ctx, &db, json!({"enabled":false}));
    assert_eq!(invoke(&mut ctx, &completion, &db, 9).unwrap(), ack);
    let history = invoke(&mut ctx, &request("proxy.history", json!({})), &db, 9).unwrap();
    let first = &history["items"][0];
    assert_eq!(first["filters"], route["filters"]);
    assert_eq!(first["filter_failure"], "privacy");
    assert_eq!(first["outcome"], "denied");
    assert_eq!(first["finished_at"], 7);
    completion.input["filter_failure"] = json!("event");
    assert!(invoke(&mut ctx, &completion, &db, 10).is_err());
    assert!(invoke(&mut ctx, &finish(&send, "denied"), &db, 10).is_err());
}

#[test]
fn legacy_audit_is_read_without_mutation_and_upgraded_on_first_write() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, config());
    let call = dispatch(&route);
    invoke(&mut ctx, &call, &db, 1).unwrap();
    // Equivalent to the G04 schema, including the minimal replay table.
    db.execute_batch(
        "ALTER TABLE attempts DROP COLUMN filters;
        ALTER TABLE attempts DROP COLUMN filter_failure;
        ALTER TABLE closed_attempts DROP COLUMN filter_failure;
        PRAGMA query_only=ON",
    )
    .unwrap();
    let history = request("proxy.history", json!({}));
    let before = invoke(&mut ctx, &history, &db, 1).unwrap();
    assert_eq!(before["items"][0]["filters"], json!([]));
    assert!(before["items"][0]["filter_failure"].is_null());
    assert_eq!(status(&mut ctx, &db)["ready"], true);
    db.execute_batch("PRAGMA query_only=OFF").unwrap();
    let mut completion = finish(&call, "success");
    completion.input["filter_failure"] = Value::Null;
    invoke(&mut ctx, &completion, &db, 2).unwrap();
    let after = invoke(&mut ctx, &history, &db, 3).unwrap();
    assert_eq!(after["items"][0]["outcome"], "success");
    assert_eq!(after["items"][0]["filters"], json!([]));
    assert_eq!(after["items"][0]["attempt"], before["items"][0]["attempt"]);
}
