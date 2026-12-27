use super::*;
mod coverage;

const DAY: i64 = 86400;

fn plan(mode: &str) -> Value {
    json!({"node":"real","app":"codex","channel":"sessions","mode":mode,
        "from":0,"to":DAY,"retain_days":30})
}

fn pending(ctx: &mut Context, input: Value) -> Call {
    let mut call = request("maintain", input, Phase::Preview);
    call.preview = Some(handle(ctx, &call).unwrap());
    call.phase = Phase::Apply;
    call
}

fn apply(ctx: &mut Context, input: Value) -> Value {
    let call = pending(ctx, input);
    let mut expected = call.preview.clone().unwrap();
    assert_eq!(expected["verified"], false);
    assert_eq!(expected["safe"], true, "{expected}");
    expected["verified"] = json!(true);
    let actual = handle(ctx, &call).unwrap();
    assert_eq!(expected, actual);
    actual
}

fn ingest(ctx: &mut Context, records: Value) -> Value {
    write(ctx, "ingest", json!({"records":records})).unwrap()
}

fn fixture(ctx: &mut Context) {
    let mut q = quota();
    q["app"] = json!("codex");
    write(
        ctx,
        "ingest",
        json!({"records":[sample("first",0), sample("second",DAY-1),
        sample("third",DAY)],"observations":[q]}),
    )
    .unwrap();
}

#[test]
fn preview_cannot_remove_data_rechecks_scope_and_preserves_snapshot_until_apply() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let input = plan("purge");
    let empty = pending(&mut ctx, input.clone());
    assert_eq!(empty.preview.as_ref().unwrap()["reason"], "no_matches");
    assert!(!dir.path().join("ledger.db").exists());
    fixture(&mut ctx);
    let prior = read(&mut ctx, "export", json!({}));
    let mut approval = pending(&mut ctx, input);
    assert_eq!(approval.preview.as_ref().unwrap()["details"], 2);
    assert_eq!(approval.preview.as_ref().unwrap()["observations"], 1);
    assert_eq!(read(&mut ctx, "export", json!({})), prior);
    assert!(handle(&mut ctx, &empty).is_err());
    approval.input["retain_days"] = json!(20);
    assert!(handle(&mut ctx, &approval).is_err());
    approval.input["retain_days"] = json!(30);
    approval.node = "remote".into();
    assert!(handle(&mut ctx, &approval).is_err());
    approval.node = "real".into();
    assert_eq!(read(&mut ctx, "export", json!({})), prior);
    ingest(&mut ctx, json!([sample("late", 22)]));
    assert!(handle(&mut ctx, &approval).is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 4);
    let done = apply(&mut ctx, plan("purge"));
    assert_eq!(done["before"]["requests"], 3);
    assert_eq!(done["after"]["requests"], 0);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
    assert_eq!(
        read(&mut ctx, "history", json!({}))["records"][0]["id"],
        "third"
    );
    assert_eq!(
        read(&mut ctx, "quota", json!({}))["observations"][0]["id"],
        "quota:1"
    );
    let sources = read(&mut ctx, "sources", json!({}));
    assert_eq!(sources["items"].as_array().unwrap().len(), 2);
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    assert!(
        db.execute("DELETE FROM entries", []).is_err(),
        "an old writer must fail"
    );
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
}

#[test]
fn invalid_or_unsafe_scope_never_cleans_nearby_history() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    fixture(&mut ctx);
    for (key, value) in [
        ("node", json!(" ")),
        ("from", json!(1)),
        ("to", json!(DAY * 367)),
        ("retain_days", json!(0)),
        ("retain_days", json!(36501)),
        ("mode", json!("drop")),
        ("channel", json!("quota")),
        ("extra", json!(1)),
    ] {
        let mut input = plan("purge");
        input[key] = value;
        assert!(handle(&mut ctx, &request("maintain", input, Phase::Preview)).is_err());
    }
    for (reason, mut scope) in [
        ("retention_window", plan("purge")),
        ("no_matches", plan("purge")),
        ("no_reduction", plan("compact")),
    ] {
        match reason {
            "retention_window" => {
                let now = chrono::Utc::now().timestamp() / DAY * DAY;
                scope["from"] = json!(now - DAY);
                scope["to"] = json!(now);
            }
            "no_matches" => scope["app"] = json!("other"),
            _ => {
                scope["from"] = json!(DAY);
                scope["to"] = json!(2 * DAY);
            }
        }
        let rejected = pending(&mut ctx, scope);
        assert_eq!(rejected.preview.as_ref().unwrap()["reason"], reason);
        assert!(handle(&mut ctx, &rejected).is_err());
    }
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    let mut day = sample("day", DAY - 1);
    day["end"] = json!(DAY + 11);
    let put = |usage| {
        ledger::Entry {
            node: "real".into(),
            rank: 3,
            native_history: false,
            metric: ledger::Metric::Usage(serde_json::from_value(usage).unwrap()),
        }
        .write(&db)
        .unwrap()
    };
    put(day);
    let cross = pending(&mut ctx, plan("purge"));
    assert_eq!(cross.preview.as_ref().unwrap()["reason"], "legacy_overlap");
    assert!(handle(&mut ctx, &cross).is_err());
    db.execute("DELETE FROM entries WHERE id='day'", [])
        .unwrap();
    let mut proxy = sample("proxy", DAY + 1);
    proxy["source"] = json!("proxy");
    proxy["status_code"] = json!(200);
    put(proxy);
    let near = pending(&mut ctx, plan("compact"));
    assert_eq!(near.preview.as_ref().unwrap()["reason"], "proxy_overlap");
    assert!(handle(&mut ctx, &near).is_err());
    assert_eq!(read(&mut ctx, "export", json!({}))["total"], 5);
}

#[test]
fn additive_daily_rows_preserve_amounts_unpriced_counts_and_live_filters() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    fixture(&mut ctx);
    let mut add = vec![];
    for id in ["alpha", "beta"] {
        let mut row = sample(id, 10);
        row["metadata_v2"] = json!({"account_ref":"one","evidence":"selected","provider_ref":"p",
            "outcome":"completed","request_id":id});
        row["cost_kind"] = json!("recorded");
        row["cost_usd"] = json!("1.20");
        row["tier"] = json!("priority");
        add.push(row);
    }
    let mut unknown = sample("unknown", 4);
    unknown["cost_kind"] = json!("unknown");
    unknown["cost_usd"] = Value::Null;
    add.push(unknown.clone());
    for key in ["input", "output", "cache_read"] {
        unknown[key] = json!(0);
    }
    unknown["metadata_v2"] = json!({"outcome":"failed","tokens_known":false});
    unknown["id"] = json!("failed");
    add.push(unknown);
    ingest(&mut ctx, json!(add));
    let before = read(&mut ctx, "summary", json!({}));
    let selected = json!({"node":"real","app":"codex","account_ref":"one","tier":"priority","status":"completed"});
    let expected = read(&mut ctx, "summary", selected.clone());
    let done = apply(&mut ctx, plan("compact"));
    assert_eq!(
        (done["details"].clone(), done["rollups"].clone()),
        (json!(6), json!(4))
    );
    assert_eq!(done["after"], done["before"]);
    assert_eq!(done["after"]["estimated_usd"], "0.000000000000000002");
    assert_eq!(done["after"]["recorded_usd"], "2.4");
    assert_eq!(done["after"]["unknown_requests"], 2);
    assert_eq!(done["after"]["unknown_token_requests"], 1);
    assert_eq!(read(&mut ctx, "summary", json!({})), before);
    assert_eq!(read(&mut ctx, "summary", selected), expected);
    assert_eq!(
        read(&mut ctx, "summary", json!({"from":1,"to":DAY}))["requests"],
        0
    );
    let days = read(&mut ctx, "history", json!({"kind":"daily"}));
    assert_eq!(days["records"].as_array().unwrap().len(), 4);
    assert!(!days.to_string().contains("request_id"));
    let mut revision = sample("first", DAY + 111);
    revision["revision"] = json!(90);
    let late = ingest(
        &mut ctx,
        json!([revision, sample("late", 10), sample("late2", 15)]),
    );
    assert_eq!(late["retired"], 1);
    assert_eq!(late["duplicates"], 1);
    assert_eq!(late["inserted"], 2);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 9);
    let daily = apply(&mut ctx, plan("compact"));
    assert_eq!(daily["days"], 4);
    assert_eq!(daily["details"], 2);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 9);
    let purge = apply(&mut ctx, plan("purge"));
    assert_eq!(purge["days"], 5);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
    assert_eq!(
        ingest(&mut ctx, json!([sample("late", 10)]))["duplicates"],
        1
    );
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
}

#[test]
fn gateway_and_node_boundaries_are_independent() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    fixture(&mut ctx);
    let mut records = vec![];
    for id in ["gateway:first", "gateway:last"] {
        let mut row = sample(id, 1);
        row["source"] = json!("gateway");
        records.push(row);
    }
    let mut batch = request("ingest", json!({"records":records}), Phase::Apply);
    batch.role = Role::Hub;
    handle(&mut ctx, &batch).unwrap();
    batch.node = "peer".into();
    handle(&mut ctx, &batch).unwrap();
    let q = json!({"channel":"gateway"});
    let original = read(&mut ctx, "summary", q.clone());
    assert_eq!(original["requests"], 4);
    let mut scope = plan("compact");
    scope["channel"] = json!("gateway");
    apply(&mut ctx, scope.clone());
    assert_eq!(read(&mut ctx, "summary", q.clone()), original);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 3);
    assert_eq!(
        read(
            &mut ctx,
            "summary",
            json!({"kind":"daily","channel":"gateway"})
        )["requests"],
        2
    );
    scope["mode"] = json!("purge");
    apply(&mut ctx, scope);
    assert_eq!(read(&mut ctx, "summary", q.clone())["requests"], 2);
    batch.node = "real".into();
    assert_eq!(handle(&mut ctx, &batch).unwrap()["retired"], 2);
    assert_eq!(read(&mut ctx, "summary", q)["requests"], 2);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 3);
}

#[test]
fn legacy_and_supplement_aliases_cannot_reintroduce_removed_records() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path().join("state"));
    let origin = dir.path().join("snapshot.db");
    let identity = "codex_session:thread-v1:example:usage:resp_original";
    let alias = ledger::public_id(identity);
    let legacy = Connection::open(&origin).unwrap();
    legacy.execute_batch(
        "CREATE TABLE proxy_request_logs(app_type TEXT, request_id TEXT, created_at INTEGER,
          model TEXT, input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT,
          last_collector TEXT,data_source TEXT,status_code INTEGER);
          INSERT INTO proxy_request_logs VALUES('codex','other',40,'m',5,11,'0.25','cc-switch','codex_session',200)"
    ).unwrap();
    legacy.execute("INSERT INTO proxy_request_logs VALUES('codex',?1,21,'m',3,17,'1.00','cc-switch','codex_session',200)",[identity]).unwrap();
    let input = json!({"sources":[{"path":origin}],"review":"all"});
    let import = |ctx: &mut Context| {
        let mut call = request("import", input.clone(), Phase::Preview);
        call.preview = Some(handle(ctx, &call)?);
        call.phase = Phase::Apply;
        handle(ctx, &call)
    };
    assert_eq!(import(&mut ctx).unwrap()["inserted"], 2);
    apply(&mut ctx, plan("purge"));
    let post = read(&mut ctx, "export", json!({}));
    assert!(!post.to_string().contains("resp_original"));
    assert!(!post.to_string().contains(&alias));
    let retry = import(&mut ctx).unwrap();
    assert_eq!(retry["retired"], 2);
    assert_eq!(retry["duplicates"], 2);
    assert_eq!(retry["decisions"]["items"][0]["reason"], "retired");
    assert_eq!(read(&mut ctx, "export", json!({})), post);
    let mut comparison = request(
        "compare",
        json!({"records":[sample(identity,21)]}),
        Phase::Query,
    );
    comparison.app = "codex".into();
    assert_eq!(
        handle(&mut ctx, &comparison).unwrap()["replayed"],
        json!([0])
    );
    assert_eq!(
        ingest(
            &mut ctx,
            json!([sample(&alias, 21), sample(identity, DAY * 2)])
        )["retired"],
        2
    );
    // The first native replay of an imported ID only adds a coverage
    // witness. Neither the original ID nor its measurement returns.
    assert_eq!(handle(&mut ctx, &comparison).unwrap()["native_matches"], 1);
    let witnessed = read(&mut ctx, "export", json!({}));
    assert_eq!(witnessed["total"], post["total"]);
    assert_ne!(witnessed["snapshot"], post["snapshot"]);
    assert!(!witnessed.to_string().contains("resp_original"));
    assert!(!witnessed.to_string().contains(&alias));
    assert_eq!(ingest(&mut ctx, json!([sample(&alias, 21)]))["retired"], 1);
    legacy.execute_batch(
        "CREATE TABLE usage_daily_rollups(date TEXT,app_type TEXT,model TEXT,request_count INTEGER,
         input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT,day_start_utc INTEGER,day_end_utc INTEGER);
         INSERT INTO usage_daily_rollups VALUES ('1970-01-01','codex','m',100,200,300,'2.3',0,86400)"
    ).unwrap();
    assert!(import(&mut ctx).is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 0);
    let mut proxy = sample("proxy", 750);
    proxy["source"] = json!("proxy");
    proxy["status_code"] = json!(200);
    assert!(write(&mut ctx, "ingest", json!({"records":[proxy]})).is_err());
    assert_eq!(read(&mut ctx, "export", json!({})), witnessed);
}

#[test]
fn v3_transfer_rejects_overwriting_a_more_recent_purge() {
    let dir = tempdir().unwrap();
    let mut a = Context::for_test(dir.path().join("a"));
    let mut b = Context::for_test(dir.path().join("b"));
    fixture(&mut a);
    let old = read(&mut a, "export", json!({}));
    apply(&mut a, plan("compact"));
    let before = read(&mut a, "export", json!({}));
    let mut cursor = Value::Null;
    loop {
        let page = read(&mut a, "export", json!({"limit":1,"cursor":cursor}));
        assert_eq!(page["schema"], 3);
        write(&mut b, "restore", json!({"page":page})).unwrap();
        cursor = page["next"].clone();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!(read(&mut b, "export", json!({})), before);
    assert!(write(&mut b, "restore", json!({"page":old})).is_err());
    assert_eq!(read(&mut b, "export", json!({})), before);
    apply(&mut b, plan("purge"));
    let newest = read(&mut b, "export", json!({}));
    assert!(write(&mut b, "restore", json!({"page":before})).is_err());
    assert_eq!(read(&mut b, "export", json!({})), newest);
    write(&mut a, "restore", json!({"page":newest})).unwrap();
    assert_eq!(read(&mut a, "export", json!({})), newest);
    assert_eq!(ingest(&mut a, json!([sample("second", 5)]))["retired"], 1);
    assert_eq!(read(&mut a, "summary", json!({}))["requests"], 1);
}

#[cfg(unix)]
#[test]
fn recovery_preserves_markers_and_refuses_pre_purge_amounts_in_either_direction() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let archive = |ctx: &mut Context, op: &str, name: &str| {
        let mut call = request(op, json!({"name":name}), Phase::Preview);
        call.preview = Some(handle(ctx, &call)?);
        call.phase = Phase::Apply;
        handle(ctx, &call)
    };
    let path = dir.path().join("ledger.db");
    fixture(&mut ctx);
    archive(&mut ctx, "backup", "old").unwrap();
    apply(&mut ctx, plan("compact"));
    let report = archive(&mut ctx, "backup", "compact").unwrap();
    assert_eq!(report["counts"]["retired"], 2);
    let compact = read(&mut ctx, "export", json!({}));
    std::fs::rename(&path, dir.path().join("first")).unwrap();
    archive(&mut ctx, "recover", "compact").unwrap();
    assert_eq!(read(&mut ctx, "export", json!({}))["rows"], compact["rows"]);
    assert_eq!(
        archive(&mut ctx, "recover", "compact").unwrap()["inserted"],
        0
    );
    assert!(archive(&mut ctx, "recover", "old").is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 3);
    apply(&mut ctx, plan("purge"));
    archive(&mut ctx, "backup", "purged").unwrap();
    assert!(archive(&mut ctx, "recover", "compact").is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
    std::fs::rename(&path, dir.path().join("second")).unwrap();
    archive(&mut ctx, "recover", "old").unwrap();
    assert!(archive(&mut ctx, "recover", "purged").is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 3);
    std::fs::rename(&path, dir.path().join("third")).unwrap();
    archive(&mut ctx, "recover", "purged").unwrap();
    assert_eq!(ingest(&mut ctx, json!([sample("first", 1)]))["retired"], 1);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
    assert_eq!(
        read(&mut ctx, "quota", json!({}))["observations"][0]["id"],
        "quota:1"
    );
}

#[test]
fn unexpected_write_rolls_back_details_marks_and_quota_together() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    fixture(&mut ctx);
    let before = read(&mut ctx, "export", json!({}));
    let approved = pending(&mut ctx, plan("purge"));
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER damage AFTER INSERT ON entries WHEN NEW.kind='retired'
      BEGIN DELETE FROM entries WHERE kind='quota'; END;",
    )
    .unwrap();
    assert!(
        handle(&mut ctx, &approved)
            .unwrap_err()
            .to_string()
            .contains("unexpected ledger writes")
    );
    assert_eq!(read(&mut ctx, "export", json!({})), before);
}
