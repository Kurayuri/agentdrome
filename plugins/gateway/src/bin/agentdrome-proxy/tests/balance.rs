use super::*;

fn weighted() -> (Mock, Connection) {
    let (mut ctx, db) = setup();
    ctx.deps["routing.select"]["id"] = json!("routing-weighted");
    ctx.deps["routing.select"]["input_fields"] = json!(["preferred"]);
    (ctx, db)
}

fn alias(ctx: &mut Mock, id: &str) {
    let mut other = ctx.directory["targets"][0].clone();
    other["id"] = json!(format!("provider:{id}"));
    other["revision"] = json!(format!("revision:{id}"));
    other["provider_ref"] = json!(id);
    other["account_ref"] = ctx.profiles[id]["account_id"].clone();
    ctx.directory["targets"].as_array_mut().unwrap().push(other);
}

fn percentages(ctx: &mut Mock, db: &Connection) -> Value {
    let state = invoke(ctx, &request("proxy.status", json!({})), db, 400).unwrap();
    let candidates = state["candidates"].as_array().unwrap();
    json!(
        candidates
            .iter()
            .map(|c| &c["quota_percent"])
            .collect::<Vec<_>>()
    )
}

#[test]
fn only_current_authorized_members_of_the_same_verified_pool_share_readings() {
    let (mut ctx, db) = weighted();
    ctx.set_balance();
    ctx.profiles.get_mut(TWO).unwrap()["account_id"] = ctx.profiles[ONE]["account_id"].clone();
    alias(&mut ctx, TWO);
    alias(&mut ctx, THREE); // same pool string, different account
    let route = apply(&mut ctx, &db, config());
    assert_eq!(percentages(&mut ctx, &db), json!([75., 75., null]));
    assert_eq!(
        ctx.quota_reads[0],
        json!({"app":"codex","node":"local",
        "target_id":format!("provider:{ONE}"),"from":100,"limit":1})
    );
    for (name, value) in [
        ("pool_ref", Value::Null),
        ("pool_ref", json!("different")),
        ("revision", json!("")),
        ("node", json!("elsewhere")),
        ("app", json!("agy")),
        ("available", json!(false)),
        ("custody", json!("hub")),
    ] {
        let original = ctx.directory["targets"][1][name].clone();
        ctx.directory["targets"][1][name] = value;
        assert_eq!(percentages(&mut ctx, &db), json!([75., null, null]));
        ctx.directory["targets"][1][name] = original;
    }
    let mut latest = ctx.quota["items"][0].clone();
    latest["provider"] = json!(TWO);
    for key in ["id", "provider_ref", "revision"] {
        latest["target_v2"][key] = ctx.directory["targets"][1][key].clone();
    }
    latest["metrics"][0]["remaining"] = json!(0.);
    ctx.quota["items"].as_array_mut().unwrap().push(latest);
    // Equal timestamps use the conservative minimum, independent of order.
    assert_eq!(percentages(&mut ctx, &db), json!([0., 0., null]));
    ctx.quota["items"][0]["at"] = json!(101);
    ctx.quota["items"][0]["last_success_at"] = json!(101);
    assert_eq!(percentages(&mut ctx, &db), json!([75., 75., null]));
    ctx.quota["items"][0]["metrics"][0]["total"] = Value::Null;
    assert_eq!(percentages(&mut ctx, &db), json!([null, null, null]));
    ctx.quota["items"][0]["target_v2"]["revision"] = json!("replaced");
    assert_eq!(percentages(&mut ctx, &db), json!([0., 0., null]));
    // Caller cannot see or use the depleted second alias.
    ctx.quota_reads.clear();
    let mut limited = dispatch(&route);
    limited.input["authorized"] = json!([{"id":ONE,"revision":4}]);
    assert_eq!(
        invoke(&mut ctx, &limited, &db, 400).unwrap()["decision"],
        "send"
    );
    assert_eq!(ctx.quota_reads.len(), 1);
    assert_eq!(ctx.quota_reads[0]["target_id"], format!("provider:{ONE}"));
    assert_eq!(ctx.calls[0]["candidates"][0]["quota_percent"], Value::Null);
}

fn fresh(call: &Call) -> Call {
    let mut other = next(call);
    other.input["request_id"] = json!(Uuid::new_v4());
    other
}

#[test]
fn preference_is_scoped_to_a_healthy_success_and_never_used_on_a_retry() {
    let (mut ctx, db) = weighted();
    let route = apply(&mut ctx, &db, config());
    let initial = dispatch(&route);
    invoke(&mut ctx, &initial, &db, 20).unwrap();
    assert!(ctx.calls[0].get("preferred").is_none());
    invoke(&mut ctx, &finish(&initial, "success"), &db, 21).unwrap();
    let first = fresh(&initial);
    invoke(&mut ctx, &first, &db, 22).unwrap();
    assert_eq!(ctx.calls[1]["preferred"], json!({"id":ONE,"revision":4}));
    invoke(&mut ctx, &finish(&first, "rejected"), &db, 23).unwrap();
    let retry = next(&first);
    assert_eq!(
        invoke(&mut ctx, &retry, &db, 24).unwrap()["route"]["provider_id"],
        TWO
    );
    assert!(ctx.calls[2].get("preferred").is_none());
    invoke(&mut ctx, &finish(&retry, "success"), &db, 25).unwrap();
    invoke(&mut ctx, &fresh(&initial), &db, 26).unwrap();
    assert_eq!(ctx.calls[3]["preferred"], json!({"id":TWO,"revision":4}));
}

#[test]
fn no_preference_for_another_lease_generation_grant_boot_or_unsupported_schema() {
    let (mut ctx, db) = weighted();
    let route = apply(&mut ctx, &db, config());
    let initial = dispatch(&route);
    invoke(&mut ctx, &initial, &db, 100).unwrap();
    invoke(&mut ctx, &finish(&initial, "success"), &db, 100).unwrap();
    let assert_absent = |ctx: &mut Mock, call: Call| {
        assert_eq!(invoke(ctx, &call, &db, 101).unwrap()["decision"], "send");
        assert!(ctx.calls.last().unwrap().get("preferred").is_none());
        invoke(ctx, &finish(&call, "denied"), &db, 101).unwrap();
    };
    let mut other = fresh(&initial);
    other.input["session_hash"] = json!("b".repeat(64));
    assert_absent(&mut ctx, other);
    let mut limited = fresh(&initial);
    limited.input["authorized"] = json!([{"id":ONE,"revision":4}]);
    assert_absent(&mut ctx, limited);
    ctx.deps["routing.select"]
        .as_object_mut()
        .unwrap()
        .remove("input_fields");
    assert_absent(&mut ctx, fresh(&initial));
    ctx.deps["routing.select"]["input_fields"] = json!(["preferred"]);
    ctx.set_balance();
    ctx.quota["items"][0]["metrics"][0]["remaining"] = json!(0.);
    assert_absent(&mut ctx, fresh(&initial));
    ctx.quota["items"][0]["metrics"][0]["remaining"] = json!(1.);
    invoke(&mut ctx, &fresh(&initial), &db, 102).unwrap();
    assert_eq!(ctx.calls.last().unwrap()["preferred"]["id"], ONE);
    let mut generation = fresh(&initial);
    generation.input["generation"] = apply(&mut ctx, &db, config())["generation"].clone();
    assert_absent(&mut ctx, generation.clone());
    let young = fresh(&generation);
    invoke(&mut ctx, &young, &db, 103).unwrap();
    invoke(&mut ctx, &finish(&young, "success"), &db, 103).unwrap();
    let mut boot = fresh(&generation);
    boot.input["boot"] = json!(Uuid::new_v4());
    assert_absent(&mut ctx, boot);
}
