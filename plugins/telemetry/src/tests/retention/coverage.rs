//! Scanner lineage survives replacement, recovery and either ordering of
//! native scans and historical imports. Measurement ownership remains separate.
use super::*;
use crate::retention;

fn comparison(ctx: &mut Context, input: Value) -> Result<Value> {
    let mut call = request("compare", input, Phase::Query);
    call.app = "codex".into();
    handle(ctx, &call)
}

fn inventory(ctx: &mut Context) -> Result<Value> {
    Ok(comparison(ctx, json!({"coverage":[0, i64::MAX]}))?["native"].take())
}

fn imported(ctx: &mut Context, file: &std::path::Path) {
    Connection::open(file).unwrap().execute_batch(
        "CREATE TABLE usage_events(node_id,request_id,created_at,app_type,model,
        provider_id,input_tokens,output_tokens,cache_read_tokens,total_cost_usd);
        INSERT INTO usage_events VALUES('real','from-log',1,'codex','model','archived',100,5,20,'1.22');
        INSERT INTO usage_events VALUES('real','historic',2,'codex','model','archived',100,5,20,'0.12');"
    ).unwrap();
    let mut call = request("import", json!({"sources":[{"path":file}]}), Phase::Preview);
    call.preview = Some(handle(ctx, &call).unwrap());
    call.phase = Phase::Apply;
    handle(ctx, &call).unwrap();
}

#[test]
fn an_imported_detail_acquires_native_coverage_once_and_keeps_its_price() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path().join("ledger"));
    imported(&mut ctx, &dir.path().join("legacy.db"));
    let old = read(&mut ctx, "export", json!({}));
    assert_eq!(old["schema"], 1);
    assert_eq!(inventory(&mut ctx).unwrap(), 0);
    let rows = read(&mut ctx, "history", json!({}));
    let event = sample("from-log", 1);
    assert_eq!(ingest(&mut ctx, json!([event]))["duplicates"], 1);
    assert_eq!(inventory(&mut ctx).unwrap(), 1);
    let mixed = read(&mut ctx, "export", json!({}));
    assert_eq!(mixed["schema"], 3);
    assert_ne!(mixed["snapshot"], old["snapshot"]);
    assert_eq!(ingest(&mut ctx, json!([event]))["duplicates"], 1);
    assert_eq!(read(&mut ctx, "export", json!({})), mixed);
    assert_eq!(
        read(&mut ctx, "history", json!({}))["records"],
        rows["records"]
    );
    assert_eq!(read(&mut ctx, "summary", json!({}))["recorded_usd"], "1.34");
    let mut copy = Context::for_test(dir.path().join("copy"));
    write(&mut copy, "restore", json!({"page":mixed})).unwrap();
    assert_eq!(inventory(&mut copy).unwrap(), 1);
    assert!(write(&mut copy, "restore", json!({"page":old})).is_err());
    apply(&mut ctx, plan("compact"));
    let compact = read(&mut ctx, "export", json!({}));
    write(&mut copy, "restore", json!({"page":compact})).unwrap();
    assert_eq!(inventory(&mut copy).unwrap(), 1);
    let check = comparison(&mut copy, json!({"records":[event, sample("historic",2)]})).unwrap();
    assert_eq!(check["replayed"], json!([0, 1]));
    assert_eq!(check["native_matches"], 1);
    assert_eq!(
        ingest(&mut copy, json!([sample("historic", 2)]))["retired"],
        1
    );
    assert_eq!(inventory(&mut copy).unwrap(), 2);
    assert!(write(&mut copy, "restore", json!({"page":compact})).is_err());
    let updated = read(&mut copy, "export", json!({}));
    write(&mut ctx, "restore", json!({"page":updated})).unwrap();
    assert_eq!(inventory(&mut ctx).unwrap(), 2);
    apply(&mut ctx, plan("purge"));
    ingest(&mut ctx, json!([sample("late", 10)]));
    assert_eq!(inventory(&mut ctx).unwrap(), 3);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
}

#[cfg(unix)]
#[test]
fn restoring_mixed_evidence_never_counts_imported_only_rows_as_missing_logs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("state");
    let mut ctx = Context::for_test(&path);
    ingest(&mut ctx, json!([sample("from-log", 1)]));
    imported(&mut ctx, &dir.path().join("legacy.db"));
    let archive = |ctx: &mut Context, op, name| {
        let mut call = request(op, json!({"name":name}), Phase::Preview);
        call.preview = Some(handle(ctx, &call)?);
        call.phase = Phase::Apply;
        handle(ctx, &call)
    };
    for name in ["mixed", "compressed"] {
        if name == "compressed" {
            apply(&mut ctx, plan("compact"));
        }
        let before = read(&mut ctx, "export", json!({}));
        let report = archive(&mut ctx, "backup", name).unwrap();
        if name == "mixed" {
            assert_eq!(report["counts"]["native_history"], 1);
        }
        std::fs::rename(path.join("ledger.db"), dir.path().join(name)).unwrap();
        assert_eq!(
            archive(&mut ctx, "recover", name).unwrap()["verified"],
            true
        );
        assert_eq!(read(&mut ctx, "export", json!({}))["rows"], before["rows"]);
        assert_eq!(inventory(&mut ctx).unwrap(), 1);
    }
    assert!(archive(&mut ctx, "recover", "mixed").is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["recorded_usd"], "1.34");
}

#[test]
fn missing_marker_evidence_blocks_a_switch_or_another_write() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    fixture(&mut ctx);
    apply(&mut ctx, plan("purge"));
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    retention::register(&db).unwrap();
    db.execute(
        "UPDATE entries SET body=json_remove(body,'$.metric.retired.native')
        WHERE kind='retired'",
        [],
    )
    .unwrap();
    assert!(inventory(&mut ctx).is_err());
    assert!(write(&mut ctx, "ingest", json!({"records":[sample("late", 3)]})).is_err());
    assert!(handle(&mut ctx, &request("export", json!({}), Phase::Query)).is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 1);
}

#[test]
fn exchanged_rollup_members_are_detected_even_when_counts_still_agree() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    for name in ["first", "second"] {
        let mut events = vec![];
        for i in 0..2 {
            let mut row = sample(&format!("{name}-{i}"), 1);
            row["metadata_v2"] = json!({"evidence":"selected","account_ref":name,
                "config_revision":"a","instance":"managed_cli"});
            events.push(row);
        }
        ingest(&mut ctx, json!(events));
    }
    let q = json!({"account_map":[{"node":"real","app":"codex","account_ref":"first",
        "alias":"A"}],"account_alias":"A","instance":"managed_cli"});
    let before = read(&mut ctx, "summary", q.clone());
    assert_eq!(before["requests"], 2);
    assert_eq!(apply(&mut ctx, plan("compact"))["rollups"], 2);
    assert_eq!(read(&mut ctx, "summary", q), before);
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    retention::register(&db).unwrap();
    db.execute_batch(
        "UPDATE entries SET body=json_set(body,'$.metric.retired.rollup',
         (SELECT id FROM entries AS d WHERE d.kind='usage'
           AND d.id<>json_extract(entries.body,'$.metric.retired.rollup')))
         WHERE kind='retired';",
    )
    .unwrap();
    assert!(retention::check_ledger(&db).is_err());
    assert!(
        handle(
            &mut ctx,
            &request("maintain", plan("purge"), Phase::Preview)
        )
        .is_err()
    );
    assert!(handle(&mut ctx, &request("export", json!({}), Phase::Query)).is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 4);
}

#[test]
fn retained_gateway_counts_missing_ids_without_becoming_legacy_authority() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let mut rows = vec![];
    for id in ["gateway:one", "gateway:two"] {
        let mut row = sample(id, 200);
        row["source"] = json!("gateway");
        rows.push(row);
    }
    let mut batch = request("ingest", json!({"records":rows}), Phase::Apply);
    batch.role = Role::Hub;
    handle(&mut ctx, &batch).unwrap();
    let mut day = sample("legacy", 0);
    day["end"] = json!(DAY);
    day["requests"] = json!(12);
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    for (rank, usage) in [(1, day), (3, sample("authoritative", 50))] {
        ledger::Entry {
            node: "real".into(),
            rank,
            native_history: false,
            metric: ledger::Metric::Usage(serde_json::from_value(usage).unwrap()),
        }
        .write(&db)
        .unwrap();
    }
    let before = read(&mut ctx, "reconcile", json!({}));
    assert_eq!(before["counts"]["no_gateway_id"], 2);
    let mut scope = plan("compact");
    scope["channel"] = json!("gateway");
    apply(&mut ctx, scope);
    assert_eq!(inventory(&mut ctx).unwrap(), 0);
    assert_eq!(read(&mut ctx, "reconcile", json!({})), before);
    let excluded = read(&mut ctx, "exclusions", json!({}));
    assert_eq!(excluded["items"][0]["witness"]["id"], "authoritative");
}
