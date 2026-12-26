use super::*;

fn observation(
    id: &str,
    at: i64,
    status: &str,
    target: &str,
    revision: &str,
    pool: Option<&str>,
    left: f64,
) -> Value {
    let metrics = if status == "ok" {
        json!([{"key":"balance","label":"balance","unit":"USD","remaining":left}])
    } else {
        json!([])
    };
    json!({"id":id,"app":"codex","at":at,"provider":target,"status":status,"metrics":metrics,
        "target_v2":{"id":target,"revision":revision,"provider_ref":target,"pool_ref":pool}})
}

#[test]
fn quota_is_ordered_by_sample_time_and_pools_require_proof() {
    let temp = tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    // A successful response can be replayed *after* the failure or rebinding.
    for item in [
        observation("new", 33, "rate_limited", "a", "1", Some("shared"), 0.),
        observation("ok", 32, "ok", "a", "1", Some("shared"), 3.),
        observation("late", 1, "ok", "a", "1", Some("shared"), 200.),
        observation("alias", 14, "ok", "b", "1", Some("shared"), 99.),
        observation("other", 13, "ok", "c", "1", None, 5.),
        observation("retired", 11, "ok", "d", "1", None, 800.),
        observation("rebound", 18, "auth_expired", "d", "2", None, 0.),
        quota(),
    ] {
        write(&mut ctx, "ingest", json!({"observations":[item]})).unwrap();
    }
    let page = read(&mut ctx, "quota_status", json!({"limit":2}));
    assert_eq!(page["pools"], 3);
    assert_eq!(page["measured_pools"], 2);
    assert_eq!(page["balances"][0]["remaining"], 8.);
    assert_eq!(page["items"][0]["status"], "rate_limited");
    assert_eq!(page["items"][0]["last_success_at"], 32);
    assert_eq!(page["items"][0]["metrics"][0]["remaining"], 3.);
    assert!(page["items"][1].get("last_success_at").is_none());
    assert_eq!(page["items"][1]["metrics"], json!([]));
    assert_eq!(page["has_more"], true);
    let page = read(&mut ctx, "quota_status", json!({"status":"ok"}));
    assert_eq!(
        page["total"], 2,
        "an old success must not hide a later failure"
    );
    let page = read(
        &mut ctx,
        "quota",
        json!({"target_id":"a","limit":1,"offset":1}),
    );
    assert_eq!(page["observations"][0]["id"], "ok");
}

#[test]
fn same_second_pool_uses_the_same_stable_id_tie_break_as_history() {
    let temp = tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    // Replay order and the target's lexical order both disagree with the
    // observation ID. A page boundary cannot change the selected balance.
    for item in [
        observation("q-2", 40, "ok", "z", "1", Some("shared"), 9.5),
        observation("q-1", 40, "ok", "a", "1", Some("shared"), 3.5),
    ] {
        write(&mut ctx, "ingest", json!({"observations":[item]})).unwrap();
    }
    let page = read(&mut ctx, "quota_status", json!({"limit":1}));
    let history = read(&mut ctx, "quota", json!({"limit":1}));
    assert_eq!(page["items"][0]["target_v2"]["id"], "z");
    assert_eq!(
        page["items"][0]["target_v2"],
        history["observations"][0]["target_v2"]
    );
    assert_eq!(page["balances"][0]["remaining"], 9.5);
    assert_eq!(page["pools"], 1);

    // A subsequent failure must move the target to the top without
    // promoting its lower-ID successful sample above the other alias.
    let failure = observation("q-3", 40, "timeout", "a", "1", Some("shared"), 0.);
    write(&mut ctx, "ingest", json!({"observations":[failure]})).unwrap();
    let page = read(&mut ctx, "quota_status", json!({"limit":1}));
    assert_eq!(page["items"][0]["status"], "timeout");
    assert_eq!(page["items"][0]["metrics"][0]["remaining"], 3.5);
    assert_eq!(page["balances"][0]["remaining"], 9.5);
    let next = read(&mut ctx, "quota_status", json!({"limit":1,"offset":1}));
    assert_eq!(next["items"][0]["target_v2"]["id"], "z");
    assert_eq!(next["balances"], page["balances"]);
}

#[test]
fn only_explicit_scoped_account_mappings_can_group_nodes() {
    let temp = tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    for (node, account) in [("one", "a"), ("two", "b"), ("three", "a")] {
        let mut row = sample("same", 43);
        row["metadata_v2"] = json!({"evidence":"verified","account_ref":account,"instance":"work","provider_ref":"p-ref"});
        let mut call = request("ingest", json!({"records":[row]}), Phase::Apply);
        call.node = node.into();
        handle(&mut ctx, &call).unwrap();
    }
    let mapping = json!([{"node":"one","app":"codex","account_ref":"a","alias":"team"},
                        {"node":"two","app":"codex","account_ref":"b","alias":"team"}]);
    let summary = read(
        &mut ctx,
        "summary",
        json!({"account_map":mapping,"instance":"work","provider":"p-ref"}),
    );
    assert_eq!(summary["requests"], 3);
    assert_eq!(summary["mapped_accounts"][0]["requests"], 2);
    let page = read(
        &mut ctx,
        "history",
        json!({"account_map":mapping,"account_alias":"team","offset":1,"limit":1}),
    );
    assert_eq!(page["records"][0]["account_alias"], "team");
    assert_eq!(page["records"][0]["node"], "two");
    assert_eq!(page["has_more"], false);
    for invalid in [
        json!({"account_ref":"a"}),
        json!({"account_alias":"team"}),
        json!({"account_map":[mapping[0],mapping[0]]}),
    ] {
        assert!(handle(&mut ctx, &request("history", invalid, Phase::Query)).is_err());
    }
    let fresh = read(
        &mut ctx,
        "history",
        json!({"node":"one","app":"codex","account_ref":"a"}),
    );
    assert_eq!(fresh["records"].as_array().unwrap().len(), 1);
    assert!(fresh["records"][0].get("account_alias").is_none());
}

#[test]
fn provider_scope_is_exact_before_pagination_and_keeps_channels_separate() {
    let temp = tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    let bound = |id: &str, at: i64| {
        let mut row = sample(id, at);
        row["metadata_v2"] = json!({"provider_ref":"p","evidence":"selected"});
        row
    };
    let mut newer = bound("new", 30);
    newer["provider"] = json!("raw");
    let mut gateway = bound("gateway:event", 60);
    gateway["source"] = json!("gateway");
    let mut other_app = bound("other-app", 33);
    other_app["app"] = json!("agy");
    let mut free = sample("plain", 50);
    free["metadata_v2"] = json!({"source_ref":"local"});
    let mut batch = request(
        "ingest",
        json!({"records":[sample("old",10),bound("first",20),newer,free,gateway,other_app]}),
        Phase::Apply,
    );
    batch.role = Role::Hub;
    handle(&mut ctx, &batch).unwrap();
    batch.node = "second".into();
    batch.input = json!({"records":[bound("new", 90)]});
    handle(&mut ctx, &batch).unwrap();

    let mut scoped = json!({"node":"real","app":"codex","provider_ref":"p","limit":1});
    let first = read(&mut ctx, "history", scoped.clone());
    assert_eq!(first["records"][0]["id"], "new");
    assert_eq!(first["has_more"], true);
    scoped["offset"] = json!(1);
    let next = read(&mut ctx, "history", scoped.clone());
    assert_eq!(next["records"][0]["id"], "first");
    assert_eq!(next["has_more"], false);
    assert_eq!(read(&mut ctx, "summary", scoped.clone())["requests"], 2);
    scoped["offset"] = json!(0);
    scoped["channel"] = json!("gateway");
    assert_eq!(
        read(&mut ctx, "history", scoped)["records"][0]["id"],
        "gateway:event"
    );
    let unbound = json!({"unbound_provider":"p","offset":1,"limit":1});
    assert_eq!(
        read(&mut ctx, "history", unbound)["records"][0]["id"],
        "old"
    );
    for invalid in [
        json!({"provider_ref":"p","node":"real"}),
        json!({"provider_ref":"p","app":"codex"}),
        json!({"provider_ref":"p","node":"","app":"codex"}),
        json!({"provider_ref":" ","node":"real","app":"codex"}),
        json!({"provider_ref":"p","node":"real","app":"codex","unbound_provider":"p"}),
        json!({"unbound_provider":" "}),
    ] {
        assert!(handle(&mut ctx, &request("history", invalid, Phase::Query)).is_err());
    }
}

#[test]
fn reconciliation_requires_a_unique_scoped_response_reference() {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    let add = |node: &str, id: &str, key: &str, at: i64, amount: u64| {
        let mut row = sample(id, at);
        row["input"] = json!(amount);
        row["metadata_v2"] = json!({"request_id":key});
        if id.starts_with("gateway:") {
            row["source"] = json!("gateway");
        }
        ledger::ingest(&db, node, "codex", true, json!({"records":[row]})).unwrap();
    };
    let linked = format!("response:{}", "0".repeat(64));
    let duplicate = format!("response:{}", "a".repeat(64));
    add("a", "first", &linked, 12, 9);
    add("a", "gateway:first", &linked, 13, 8);
    add("b", "gateway:first", &linked, 15, 9);
    add("a", "second", &duplicate, 11, 3);
    add("a", "third", &duplicate, 11, 3);
    add("a", "gateway:second", &duplicate, 11, 3);
    add("a", "no-id", "session-23", 11, 3);
    add("a", "gateway:no-id", "session-23", 11, 3);
    let page = query::reconcile(&db, &query::Filter::default()).unwrap();
    assert_eq!(
        page["counts"],
        json!({"no_session_id":1,"no_gateway_id":1,"gateway_only":1,"sessions_only":0,"linked":1,"ambiguous":1})
    );
    assert_eq!(page["pairs"][0]["status"], "different");
    assert_eq!(page["pairs"][1]["status"], "ambiguous");
    assert!(page["pairs"][1].get("sessions").is_none());
    assert_eq!(
        query::summary(&db, &query::Filter::default(), true).unwrap()["requests"],
        4
    );
    let filter = serde_json::from_value(json!({"node":"a","from":11,"to":13})).unwrap();
    let page = query::reconcile(&db, &filter).unwrap();
    assert_eq!(page["counts"]["linked"], 0);
    assert_eq!(page["counts"]["sessions_only"], 1);
}

#[test]
fn legacy_compaction_key_is_private_and_matches_in_both_directions() {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    let legacy = "codex_session:thread-v1:demo:usage:resp_fixture";
    let safe = ledger::public_id(legacy);
    assert_ne!(safe, legacy);
    let data = |id: &str| json!({"records":[sample(id,34)]});
    // A restored snapshot preserves its original ID and digest verbatim.
    let original = ledger::Entry {
        node: "old".to_owned(),
        rank: 0,
        native_history: false,
        metric: ledger::Metric::Usage(serde_json::from_value(sample(legacy, 34)).unwrap()),
    };
    original.write(&db).unwrap();
    assert_eq!(
        compare::compare(&db, "old", "codex", data(&safe)).unwrap()["unchanged"],
        1
    );
    assert_eq!(
        ledger::ingest(&db, "old", "codex", false, data(&safe)).unwrap()["duplicates"],
        1
    );
    assert_eq!(
        ledger::ingest(&db, "new", "codex", false, data(&safe)).unwrap()["inserted"],
        1
    );
    assert_eq!(
        ledger::ingest(&db, "new", "codex", false, data(legacy)).unwrap()["duplicates"],
        1
    );
    let history = query::history(&db, &Default::default(), false).unwrap();
    assert_eq!(history["records"].as_array().unwrap().len(), 2);
    assert!(!history.to_string().contains("resp_fixture"));
    assert_eq!(
        ledger::lookup(&db, original.key()).unwrap().as_ref(),
        Some(&original)
    );
    // An older external ledger could already contain both spellings. Never
    // pick one arbitrarily or let that count as complete scanner coverage.
    let mut duplicate = original;
    if let ledger::Metric::Usage(u) = &mut duplicate.metric {
        u.id.clone_from(&safe);
    }
    duplicate.write(&db).unwrap();
    assert!(compare::compare(&db, "old", "codex", data(&safe)).is_err());
    assert!(ledger::ingest(&db, "old", "codex", false, data(legacy)).is_err());
}
