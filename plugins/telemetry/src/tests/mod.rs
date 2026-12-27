#[cfg(unix)]
mod backups;
mod migration;
mod queries;
mod retention;
mod revisions;
use super::*;
use tempfile::tempdir;

fn request(op: &str, input: Value, phase: Phase) -> Call {
    Call {
        capability: format!("telemetry.{op}"),
        node: "real".into(),
        app: String::new(),
        instance: "default".into(),
        input,
        phase,
        preview: None,
        local_node: "real".into(),
        hub_id: None,
        role: Default::default(),
    }
}

fn read(ctx: &mut Context, op: &str, input: Value) -> Value {
    handle(ctx, &request(op, input, Phase::Query)).unwrap()
}

fn write(ctx: &mut Context, op: &str, input: Value) -> Result<Value> {
    handle(ctx, &request(op, input, Phase::Apply))
}

fn sample(id: &str, at: i64) -> Value {
    json!({"id":id,"app":"codex","at":at,"model":"model","provider":"p","input":80,"output":5,
        "cache_read":20,"source":"codex_session","cost_kind":"estimate","cost_usd":"0.000000000000000001"})
}

fn quota() -> Value {
    json!({"id":"quota:1","app":"agy","at":22,"provider":"q","status":"ok",
        "metrics":[{"key":"w","label":"week","percent":12.5,"reset_at":86400}]})
}

#[test]
fn concurrent_usage_and_quota_writers_open_a_new_or_existing_ledger() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    // The scheduler starts independent lanes. Each plugin process opens its own
    // connection, including on the first poll of a newly initialized node.
    for outcome in ["inserted", "duplicates"] {
        let ready = std::sync::Barrier::new(6);
        std::thread::scope(|scope| {
            for i in 0..6 {
                let ready = &ready;
                scope.spawn(move || {
                    let mut ctx = Context::for_test(path);
                    let batch = if i % 2 == 0 {
                        json!({"records":[sample(&format!("usage-{i}"), 20+i)]})
                    } else {
                        let mut row = quota();
                        row["id"] = json!(format!("quota-{i}"));
                        json!({"observations":[row]})
                    };
                    ready.wait();
                    assert_eq!(write(&mut ctx, "ingest", batch).unwrap()[outcome], 1);
                });
            }
        });
        let mut ctx = Context::for_test(path);
        assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 3);
        let result = read(&mut ctx, "quota", json!({}));
        assert_eq!(result["observations"].as_array().unwrap().len(), 3);
    }
}

#[test]
fn retries_untrusted_node_rejected_batch_and_revisions() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let data =
        json!({"node":"forged","records":[sample("a",20),sample("b",21)],"observations":[quota()]});
    let preview = handle(&mut ctx, &request("ingest", data.clone(), Phase::Preview)).unwrap();
    assert_eq!(preview["inserted"], 3);
    assert!(!dir.path().join("ledger.db").exists());
    assert_eq!(
        write(&mut ctx, "ingest", data.clone()).unwrap()["inserted"],
        3
    );
    assert_eq!(
        write(&mut ctx, "ingest", data.clone()).unwrap()["duplicates"],
        3
    );
    let mut bad = sample("bad", 32);
    bad["cost_usd"] = json!("-3");
    assert!(
        write(
            &mut ctx,
            "ingest",
            json!({"records":[sample("new",34),bad]})
        )
        .is_err()
    );
    let sum = read(&mut ctx, "summary", json!({}));
    assert_eq!(sum["requests"], 2);
    assert_eq!(sum["estimated_usd"], "0.000000000000000002");
    assert_eq!(sum["groups"][0]["node"], "real");
    assert_eq!(
        read(&mut ctx, "quota", json!({"node":"forged"}))["observations"],
        json!([])
    );
    assert_eq!(
        read(&mut ctx, "quota", json!({"node":"real"}))["observations"][0]["metrics"][0]["percent"],
        12.5
    );
    let mut enrichment = sample("b", 21);
    enrichment["revision"] = json!(2);
    enrichment["input"] = json!(100);
    assert_eq!(
        write(&mut ctx, "ingest", json!({"records":[enrichment]})).unwrap()["updated"],
        1
    );
    write(&mut ctx, "ingest", data).unwrap();
    let page = read(&mut ctx, "history", json!({"limit":1}));
    assert_eq!(page["has_more"], true);
    assert_eq!(page["records"][0]["input"], 100);
    assert_eq!(
        read(&mut ctx, "summary", json!({"from":20,"to":21}))["requests"],
        1
    );
}

#[test]
fn multipage_replacement_checks_order_digest_generation_and_replay() {
    let source = tempdir().unwrap();
    let target = tempdir().unwrap();
    let mut a = Context::for_test(source.path());
    let mut b = Context::for_test(target.path());
    write(
        &mut a,
        "ingest",
        json!({"records":[sample("first",1),sample("second",2)],"observations":[quota()]}),
    )
    .unwrap();
    write(
        &mut b,
        "ingest",
        json!({"records":[sample("keep-until-commit",4)]}),
    )
    .unwrap();
    let first = read(&mut a, "export", json!({"limit":1}));
    let second = read(&mut a, "export", json!({"limit":1,"cursor":first["next"]}));
    let third = read(&mut a, "export", json!({"limit":1,"cursor":second["next"]}));
    assert_eq!(third["next"], Value::Null);
    assert!(write(&mut b, "restore", json!({"page":second})).is_err());
    for _ in 0..2 {
        assert_eq!(
            write(&mut b, "restore", json!({"page":first})).unwrap()["complete"],
            false
        );
    }
    let mut tampered = second.clone();
    tampered["rows"][0]["node"] = json!("wrong");
    assert!(write(&mut b, "restore", json!({"page":tampered})).is_err());
    assert!(write(&mut b, "restore", json!({"page":third})).is_err());
    assert_eq!(
        read(&mut b, "history", json!({}))["records"][0]["id"],
        "keep-until-commit"
    );
    write(
        &mut b,
        "ingest",
        json!({"records":[sample("concurrent",5)]}),
    )
    .unwrap();
    assert!(write(&mut b, "restore", json!({"page":second})).is_err());
    for page in [&first, &second, &third, &third] {
        let result = write(&mut b, "restore", json!({"page":page})).unwrap();
        assert_eq!(result["complete"], page["next"].is_null());
    }
    for op in ["summary", "history", "quota", "export"] {
        assert_eq!(read(&mut a, op, json!({})), read(&mut b, op, json!({})));
    }
    write(&mut a, "ingest", json!({"records":[sample("new",8)]})).unwrap();
    assert!(
        handle(
            &mut a,
            &request("export", json!({"cursor":first["next"]}), Phase::Query)
        )
        .is_err()
    );
}

#[test]
fn empty_ledger_exports_are_identical_and_restore_without_creating_source() {
    let dir = tempdir().unwrap();
    let mut empty = Context::for_test(dir.path().join("empty"));
    let mut dest = Context::for_test(dir.path().join("dest"));
    let first = read(&mut empty, "export", json!({}));
    assert_eq!(first, read(&mut empty, "export", json!({})));
    assert_eq!(first["total"], 0);
    assert!(!dir.path().join("empty").exists());
    write(&mut dest, "restore", json!({"page":first})).unwrap();
    assert_eq!(first, read(&mut dest, "export", json!({})));
}

#[test]
fn historical_replays_keep_cost_and_wrong_app_is_rejected() {
    let d = tempdir().unwrap();
    let mut ctx = Context::for_test(d.path());
    let data = sample("one", 10);
    write(&mut ctx, "ingest", json!({"records":[data]})).unwrap();
    let mut changed = data.clone();
    changed["cost_usd"] = json!("0.190");
    assert_eq!(
        write(&mut ctx, "ingest", json!({"records":[changed]})).unwrap()["duplicates"],
        1
    );
    assert_eq!(
        read(&mut ctx, "summary", json!({}))["cost_usd"],
        "0.000000000000000001"
    );
    let mut call = request("ingest", json!({"records":[data]}), Phase::Apply);
    call.app = "agy".into();
    assert!(handle(&mut ctx, &call).is_err());
}

#[test]
fn v1_snapshot_and_receipt_match_the_original_binary() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../../crates/metrics/tests/v1.json")).unwrap();
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let rows = json!({"records":[fixture["usage"]],"observations":[fixture["observation"]]});
    assert_eq!(write(&mut ctx, "ingest", rows).unwrap(), fixture["receipt"]);
    write(&mut ctx, "restore", json!({"page":fixture["snapshot"]})).unwrap();
    assert_eq!(read(&mut ctx, "export", json!({})), fixture["snapshot"]);
}

#[test]
fn v2_snapshot_keeps_one_schema_across_mixed_pages_and_cannot_downgrade() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    let mut record = sample("later", 3);
    record["metadata_v2"] = json!({"request_id":"abc"});
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("first",1),record]}),
    )
    .unwrap();
    let first = read(&mut ctx, "export", json!({"limit":1}));
    let next = read(
        &mut ctx,
        "export",
        json!({"limit":1,"cursor":first["next"]}),
    );
    assert_eq!(first["schema"], 2);
    assert_eq!(next["schema"], 2);
    let mut b = Context::for_test(dir.path().join("other"));
    for page in [&first, &next] {
        write(&mut b, "restore", json!({"page":page})).unwrap();
    }
    assert_eq!(
        read(&mut b, "export", json!({})),
        read(&mut ctx, "export", json!({}))
    );
    let mut wrong = first;
    wrong["schema"] = json!(1);
    assert!(write(&mut b, "restore", json!({"page":wrong})).is_err());
}

#[test]
fn a_first_reader_sees_only_committed_schema_and_never_repairs_the_live_file() {
    let folder = tempdir().unwrap();
    let path = folder.path().join("ledger.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; CREATE TABLE metadata(id INTEGER PRIMARY KEY,stamp TEXT);")
        .unwrap();
    let reader = open(&path, false, true).unwrap();
    assert_eq!(
        reader
            .query_row("SELECT count(*) FROM reported", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    writer.execute_batch("COMMIT").unwrap();
    let preview = open(&path, true, false).unwrap();
    assert_eq!(
        preview
            .query_row("SELECT count(*) FROM reported", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        writer
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='reported'",
                [],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
    ledger::init(&writer).unwrap();
    assert!(
        open(&path, false, true)
            .unwrap()
            .is_readonly(rusqlite::DatabaseName::Main)
            .unwrap()
    );
}
