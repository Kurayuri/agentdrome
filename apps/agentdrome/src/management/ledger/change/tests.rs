use super::*;

fn zero() -> Value {
    json!({"requests":0,"unknown_requests":0,"unknown_token_requests":0,"input":0,
        "output":0,"cache_read":0,"cache_write":0,
        "estimated_usd":"0","recorded_usd":"0","cost_usd":"0"})
}

#[test]
fn aggregate_money_preserves_the_full_ledger_range_and_checks_addition() {
    let mut totals = zero();
    totals["recorded_usd"] = json!("170141183460469231731.687303715884105726");
    totals["estimated_usd"] = json!("0.000000000000000001");
    totals["cost_usd"] = json!("170141183460469231731.687303715884105727");
    assert_eq!(project::totals(&totals).unwrap(), totals);
    totals["estimated_usd"] = json!("0.000000000000000002");
    assert!(project::totals(&totals).is_err());
    for value in ["-1", "1.", "01", "0.0000000000000000001", "1e9", "0 1"] {
        let mut bad = zero();
        bad["recorded_usd"] = json!(value);
        bad["cost_usd"] = json!(value);
        assert!(project::totals(&bad).is_err());
    }
}

#[test]
fn maintenance_binds_stamp_source_channel_and_whole_utc_days() {
    let scope = json!({"app":"codex","source":"retired-source","channel":"sessions",
        "from":86400,"to":172800,"retain_days":30,"generation":4,"stamp":"a".repeat(32)});
    for (key, value) in [
        ("source", json!("")),
        ("target", json!("other")),
        ("channel", json!("all")),
        ("app_instance", json!("default")),
        ("mode", json!("purge")),
        ("from", json!(-1)),
        ("from", json!(1)),
        ("to", json!(86400)),
        ("to", json!(368 * 86400)),
        ("retain_days", json!(0)),
        ("stamp", json!("abc")),
    ] {
        let mut bad = scope.clone();
        bad[key] = value;
        assert!(Write::build("ledger.compact", bad).is_err(), "{key}");
    }
    let op = Write::build("ledger.compact", scope).unwrap();
    assert_eq!(op.req.capability, "telemetry.maintain");
    assert!(op.req.app.is_empty());
    assert_eq!(op.req.input["mode"], "compact");
    assert_eq!(op.req.input["node"], "retired-source");
    let mut preview = op.req.input.clone();
    let mut info = json!({"ledger_snapshot":"a".repeat(32),"receipt":"b".repeat(64),
        "before":zero(),"after":zero(),"safe":false,"reason":"no_matches",
        "verified":false,"details":0,"days":0,"observations":0,"rollups":0});
    preview
        .as_object_mut()
        .unwrap()
        .append(info.as_object_mut().unwrap());
    let review = op.review("target", &preview).unwrap();
    assert_eq!(review["target_node"], "target");
    assert_eq!(review["safe"], false);
    for (key, value) in [
        ("node", json!("target")),
        ("ledger_snapshot", json!("c".repeat(32))),
        ("mode", json!("purge")),
        ("safe", json!(true)),
    ] {
        let mut bad = preview.clone();
        bad[key] = value;
        assert!(op.review("target", &bad).is_err());
    }
}

#[test]
fn restore_stops_on_any_conflict_and_does_not_accept_different_receipts() {
    let op = Write::build("ledger.recover", json!({"name":"media","generation":3})).unwrap();
    let mut raw = json!({"name":"media","operation":"telemetry.recover","source_node":"former",
        "sha256":"c".repeat(64),"receipt":"a".repeat(64),"merged_sha256":"e".repeat(64),
        "counts":{"nodes":1,"details":2,"days":0,"gateway":0,"observations":0},
        "records":2,"inserted":1,"duplicates":0,"conflicts":1,"safe":false,"verified":false});
    assert_eq!(op.review("dest", &raw).unwrap()["safe"], false);
    raw["safe"] = json!(true);
    assert!(op.review("dest", &raw).is_err());
    raw["conflicts"] = json!(0);
    assert!(op.review("dest", &raw).is_err());
    raw["duplicates"] = json!(1);
    let mut reply = raw.clone();
    reply["verified"] = json!(true);
    assert!(op.receipt(raw.clone(), reply.clone()).is_ok());
    reply["sha256"] = json!("d".repeat(64));
    assert!(op.receipt(raw, reply).is_err());
}

#[test]
fn retry_never_accepts_a_batch_or_hub_and_only_discloses_the_reviewed_row() {
    let selected =
        json!({"id":5,"at":129,"lane":"usage","position":4,"app":"codex","generation":7});
    for (k, v) in [
        ("id", json!(0)),
        ("id", json!(1_u64 << 53)),
        ("lane", json!("other")),
        ("hub_id", json!("elsewhere")),
        ("original", json!({"batch":1})),
    ] {
        let mut bad = selected.clone();
        bad[k] = v;
        assert!(Write::build("ledger.retry", bad).is_err());
    }
    let op = Write::build("ledger.retry", selected).unwrap();
    assert_eq!(op.req.input, json!({"id":5}));
    let raw = json!({"id":5,"digest":"a".repeat(64),"lane":"usage","superseded":true,
        "original":{"records":[{"id":"private"}]},"message":"private"});
    let shown = op.review("target", &raw).unwrap();
    assert!(!shown.to_string().contains("private"));
    assert_eq!(shown["app"], "codex");
    assert_eq!(shown["position"], 4);
    assert!(
        op.receipt(raw.clone(), json!({"id":5,"status":"ok"}))
            .is_err()
    );
    assert!(
        op.receipt(raw.clone(), json!({"id":6,"status":"ok","superseded":true}))
            .is_err()
    );
    assert!(
        op.receipt(raw, json!({"id":5,"status":"ok","superseded":true}))
            .is_ok()
    );
}
