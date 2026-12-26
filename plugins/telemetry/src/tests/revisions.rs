//! The pre-ingest comparison controls the send queue. Exercise it together
//! with the durable receipt and the actual stored row, including old senders.
use super::*;

fn check(old: &Value, rank: u8, incoming: &Value, expected: &str) {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    let prior = ledger::Entry {
        node: "origin".into(),
        rank,
        // Imported details have already been witnessed by the native scanner.
        native_history: rank > 0,
        metric: ledger::Metric::Usage(serde_json::from_value(old.clone()).unwrap()),
    };
    prior.validate().unwrap();
    prior.write(&db).unwrap();
    let stamp = ledger::stamp(&db).unwrap();
    let batch = json!({"records":[incoming]});
    if old["source"] != "gateway" {
        let compared = compare::compare(&db, "origin", "codex", batch.clone()).unwrap();
        let skipped = if expected == "duplicates" {
            json!([0])
        } else {
            json!([])
        };
        assert_eq!(compared["replayed"], skipped, "{incoming}");
    }
    let result = ledger::ingest(&db, "origin", "codex", true, batch).unwrap();
    assert_eq!(result[expected], 1, "{incoming} -> {result}");
    let stored = ledger::lookup(&db, prior.key()).unwrap().unwrap();
    if expected == "updated" {
        assert_ne!(ledger::stamp(&db).unwrap(), stamp);
        assert_eq!(
            stored.metric,
            ledger::Metric::Usage(serde_json::from_value(incoming.clone()).unwrap())
        );
    } else {
        assert_eq!(ledger::stamp(&db).unwrap(), stamp);
        assert_eq!(stored, prior);
    }
}

#[test]
fn only_newer_response_facts_reopen_a_native_measurement() {
    let mut initial = sample("same", 12);
    initial["revision"] = json!(2);
    initial["metadata_v2"] = json!({"request_tier":"priority", "source_ref":"codex:default"});
    for field in [
        json!({"response_tier":"priority"}),
        json!({"response_model":"model"}),
        json!({"outcome":"cancelled"}),
        json!({"request_id":format!("response:{}", "a".repeat(64))}),
    ] {
        let mut revised = initial.clone();
        revised["metadata_v2"]
            .as_object_mut()
            .unwrap()
            .extend(field.as_object().unwrap().clone());
        // Same and earlier scanner revisions keep their original receipt.
        check(&initial, 0, &revised, "duplicates");
        revised["revision"] = json!(3);
        check(&initial, 0, &revised, "updated");
        check(&revised, 0, &initial, "duplicates");
        check(&initial, 1, &revised, "duplicates");
        let mut incomplete = initial.clone();
        incomplete["revision"] = json!(4);
        check(&revised, 0, &incomplete, "duplicates");
    }
    for (field, value) in [
        ("status_code", 429),
        ("success_count", 0),
        ("first_token_ms", 100),
        ("latency_ms", 240),
    ] {
        let mut response = initial.clone();
        response[field] = json!(value);
        response["revision"] = json!(3);
        check(&initial, 0, &response, "updated");
    }
}

#[test]
fn price_request_and_wire_version_do_not_count_as_response_evidence() {
    let initial = sample("same", 12);
    let mut candidate = initial.clone();
    candidate["revision"] = json!(99);
    candidate["cost_usd"] = json!("42");
    candidate["tier_source"] = json!("request");
    candidate["tier"] = json!("fast");
    candidate["metadata_v2"] = json!({"request_tier":"fast"});
    check(&initial, 0, &candidate, "duplicates");
    candidate["tier_source"] = json!("response");
    check(&initial, 0, &candidate, "updated");
    let mut previous = initial;
    previous["tier"] = json!("fast");
    previous["tier_source"] = json!("response");
    candidate["metadata_v2"]["response_tier"] = json!("fast");
    check(&previous, 0, &candidate, "duplicates");
    candidate["metadata_v2"]["response_tier"] = json!("default");
    candidate["tier"] = json!("default");
    check(&previous, 0, &candidate, "updated");
    for row in [&mut previous, &mut candidate] {
        row["id"] = json!("gateway:same");
        row["source"] = json!("gateway");
    }
    check(&previous, 0, &candidate, "duplicates");
}

#[test]
fn response_corrections_cannot_reassign_or_silently_discard_other_evidence() {
    let mut prior = sample("correction", 12);
    prior["metadata_v2"] = json!({"source_ref":"one","account_ref":"account","evidence":"selected",
        "outcome":"success","response_tier":"priority","request_id":format!("response:{}", "1".repeat(64))});
    let mut after = prior.clone();
    after["revision"] = json!(1);
    after["metadata_v2"]["outcome"] = json!("failed");
    check(&prior, 0, &after, "updated");
    check(&sample("correction", 12), 0, &after, "conflicts");
    for (field, value) in [
        ("account_ref", json!("other")),
        ("source_ref", json!("two")),
        ("request_id", json!(format!("response:{}", "2".repeat(64)))),
        ("response_tier", Value::Null),
    ] {
        let mut changed = after.clone();
        changed["metadata_v2"][field] = value;
        check(&prior, 0, &changed, "conflicts");
    }
    after["provider"] = json!("other");
    check(&prior, 0, &after, "conflicts");
}

#[test]
fn changing_counters_time_or_model_cannot_erase_confirmed_response_facts() {
    let mut prior = sample("correction", 12);
    prior["revision"] = json!(1);
    prior["cost_usd"] = json!("0.0000935");
    prior["metadata_v2"] = json!({"response_tier":"priority", "response_model":"model",
        "source_ref":"one", "outcome":"success"});
    prior["status_code"] = json!(200);
    prior["success_count"] = json!(1);
    prior["first_token_ms"] = json!(25);
    prior["latency_ms"] = json!(80);
    let mut revised = prior.clone();
    revised["revision"] = json!(2);
    revised["output"] = json!(6);
    revised["cost_usd"] = json!("0.0000955");
    check(&prior, 0, &revised, "updated");
    for key in ["response_tier", "response_model", "outcome"] {
        let mut missing = revised.clone();
        missing["metadata_v2"][key] = Value::Null;
        check(&prior, 0, &missing, "conflicts");
    }
    for key in [
        "success_count",
        "status_code",
        "first_token_ms",
        "latency_ms",
    ] {
        let mut missing = revised.clone();
        missing[key] = Value::Null;
        check(&prior, 0, &missing, "conflicts");
    }
    for (key, value) in [("at", json!(13)), ("model", json!("new"))] {
        let mut shifted = prior.clone();
        shifted[key] = value;
        shifted["revision"] = json!(2);
        shifted["metadata_v2"]["response_tier"] = Value::Null;
        shifted["cost_usd"] = json!("0.0000635");
        check(&prior, 0, &shifted, "conflicts");
    }
    let mut legacy = sample("correction", 12);
    legacy["tier"] = json!("priority");
    legacy["tier_source"] = json!("response");
    let mut downgrade = legacy.clone();
    downgrade["revision"] = json!(1);
    downgrade["tier_source"] = json!("request");
    downgrade["output"] = json!(6);
    check(&legacy, 0, &downgrade, "conflicts");
}

#[test]
fn an_unmeasured_revision_cannot_zero_a_measured_request() {
    let mut measured = sample("known", 1);
    measured["metadata_v2"] = json!({"source_ref":"one"});
    let mut unknown = measured.clone();
    unknown["metadata_v2"]["tokens_known"] = json!(false);
    for key in ["input", "output", "cache_read"] {
        unknown[key] = json!(0);
    }
    unknown["cost_usd"] = Value::Null;
    unknown["cost_kind"] = json!("unknown");
    unknown["revision"] = json!(1);
    check(&measured, 0, &unknown, "conflicts");
    measured["revision"] = json!(2);
    check(&unknown, 0, &measured, "updated");
}

#[test]
fn revised_counters_must_preserve_an_existing_gateway_link() {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    let ingest = |row: &Value| {
        ledger::ingest(&db, "origin", "codex", true, json!({"records":[row]})).unwrap()
    };
    let report = || query::reconcile(&db, &query::Filter::default()).unwrap();
    let link = format!("response:{}", "a".repeat(64));
    let other = format!("response:{}", "b".repeat(64));
    for (id, key) in [("gateway:first", &link), ("gateway:second", &other)] {
        let mut gateway = sample(id, 12);
        gateway["source"] = json!("gateway");
        gateway["metadata_v2"] = json!({"request_id":key});
        ingest(&gateway);
    }
    let mut row = sample("native", 12);
    row["input"] = json!(79);
    row["metadata_v2"] = json!({"request_id":link});
    ingest(&row);
    let before = report();
    assert_eq!(before["pairs"][0]["status"], "different");
    row["input"] = json!(80);
    row["revision"] = json!(2);
    for key in [json!(other), Value::Null] {
        let mut changed = row.clone();
        changed["metadata_v2"]["request_id"] = key;
        assert_eq!(ingest(&changed)["conflict_indices"], json!([0]));
        assert_eq!(report(), before);
    }
    assert_eq!(ingest(&row)["updated"], 1);
    let after = report();
    assert_eq!(after["counts"], before["counts"]);
    assert_eq!(after["pairs"][0]["status"], "matched");
    assert_eq!(after["pairs"][0]["gateway"]["id"], "gateway:first");
    assert_eq!(after["pairs"][0]["request_id"], link);
}
