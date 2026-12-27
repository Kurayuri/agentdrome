use super::*;

fn page(input: Value) -> Call {
    serde_json::from_value(
        json!({"phase":"preview", "input":input, "node":"a", "app":"",
        "capability":"telemetry.reprice", "instance":"default"}),
    )
    .unwrap()
}

fn sample(id: &str, at: i64) -> Value {
    json!({"id":id,"at":at,"model":"m","app":"demo","provider":"p",
        "input":1,"output":1,"source":"fixture","revision":8})
}

fn new_db(rows: Value) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    ledger::ingest(&db, "a", "demo", false, json!({"records":rows})).unwrap();
    db
}

fn quoted(mut input: Value) -> Result<Value> {
    for row in input["records"].as_array_mut().unwrap() {
        if row["id"] == "unknown" {
            continue;
        }
        row["cost_kind"] = json!("estimate");
        row["cost_usd"] = json!("0.2");
        row["quote_v2"] = json!({"model":"m","version":"1","catalog":"fixture","tier_multiplier":"1",
            "provider_multiplier":"1","components":{"input":"0.1","output":"0.1","cache_read":"0","cache_write":"0"}});
    }
    Ok(input)
}

#[test]
fn skips_zero_older_amounts_unmeasured_rows_and_day_totals() {
    let mut recorded = sample("zero", 2);
    recorded["cost_kind"] = json!("recorded");
    recorded["cost_usd"] = json!("0");
    let mut measured = sample("estimate", 3);
    measured["cost_kind"] = json!("estimate");
    measured["cost_usd"] = json!("1.1");
    let mut unmeasured = sample("unmeasured", 4);
    unmeasured["metadata_v2"] = json!({"tokens_known":false});
    unmeasured["input"] = json!(0);
    unmeasured["output"] = json!(0);
    let db = new_db(json!([
        recorded,
        measured,
        unmeasured,
        sample("detail", 5),
        sample("unknown", 6)
    ]));
    let mut day = sample("daily", 10);
    day["end"] = json!(86410);
    day["requests"] = json!(40);
    Entry {
        node: "a".into(),
        rank: 2,
        native_history: false,
        metric: Metric::Usage(serde_json::from_value(day).unwrap()),
    }
    .write(&db)
    .unwrap();

    let mut call = page(json!({}));
    let stamp = ledger::stamp(&db).unwrap();
    let preview = run(&db, &call, quoted).unwrap();
    assert_eq!(ledger::stamp(&db).unwrap(), stamp);
    assert_eq!(preview["eligible"], 2);
    assert_eq!(preview["repriced"], 1);
    assert_eq!(preview["unknown"], 1);
    assert_eq!(preview["estimated_usd"], "0.2");
    assert_eq!(
        preview["skipped"],
        json!({"priced":2,"unmeasured":1,"day":1})
    );
    assert_eq!(preview["changes"][0]["id"], "detail");
    call.phase = Phase::Apply;
    call.preview = Some(preview.clone());
    assert_eq!(run(&db, &call, quoted).unwrap(), preview);
    assert_ne!(ledger::stamp(&db).unwrap(), stamp);
    assert!(run(&db, &call, quoted).is_err());
    let total = query::summary(&db, &query::Filter::default(), false).unwrap();
    assert_eq!(total["estimated_usd"], "1.3");
    assert_eq!(total["recorded_usd"], "0");
    let second = run(&db, &page(json!({})), quoted).unwrap();
    assert_eq!(second["repriced"], 0);
    assert_eq!(second["skipped"]["priced"], 3);
    let history = query::history(&db, &query::Filter::default(), false).unwrap();
    let row = &history["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == "detail")
        .unwrap();
    assert_eq!(row["revision"], 8);
    assert_eq!(row["quote_v2"]["version"], "1");
}

#[test]
fn preview_revalidates_full_quote_ledger_generation_and_page() {
    let db = new_db(json!([sample("a", 2), sample("b", 1)]));
    let mut call = page(json!({"limit":1}));
    call.preview = Some(run(&db, &call, quoted).unwrap());
    call.phase = Phase::Apply;
    assert!(
        run(&db, &call, |value| {
            let mut data = quoted(value)?;
            data["records"][0]["quote_v2"]["version"] = json!("2");
            Ok(data)
        })
        .is_err()
    );
    assert!(
        run(&db, &call, |value| {
            let mut data = quoted(value)?;
            data["records"][0]["model"] = json!("other");
            Ok(data)
        })
        .is_err()
    );
    assert!(run(&db, &call, |_| Ok(json!({"records":[]}))).is_err());
    call.input["offset"] = json!(1);
    assert!(run(&db, &call, quoted).is_err());
    call.input = json!({"limit":1});
    ledger::bump(&db).unwrap();
    assert!(run(&db, &call, quoted).is_err());
    assert_eq!(
        query::summary(&db, &query::Filter::default(), false).unwrap()["unknown_requests"],
        2
    );
}

#[test]
fn pages_are_stable_and_channel_scoped() {
    let db = new_db(json!([sample("a", 2), sample("b", 1)]));
    let mut gateway = sample("gateway:x", 3);
    gateway["source"] = json!("gateway");
    ledger::ingest(&db, "b", "demo", true, json!({"records":[gateway]})).unwrap();
    for (i, id) in ["a", "b"].into_iter().enumerate() {
        let mut call = page(json!({"offset":i,"limit":1}));
        call.preview = Some(run(&db, &call, quoted).unwrap());
        call.phase = Phase::Apply;
        let report = run(&db, &call, quoted).unwrap();
        assert_eq!(report["changes"][0]["id"], id);
        assert_eq!(report["has_more"], i == 0);
        assert_eq!(
            report["next_offset"],
            if i == 0 { json!(1) } else { Value::Null }
        );
    }
    assert_eq!(
        run(&db, &page(json!({})), |_| panic!("nothing to quote")).unwrap()["eligible"],
        0
    );
    let gateway = run(&db, &page(json!({"channel":"gateway","node":"b"})), quoted).unwrap();
    assert_eq!(gateway["changes"][0]["id"], "gateway:x");
    assert!(run(&db, &page(json!({"limit":501})), quoted).is_err());
}
