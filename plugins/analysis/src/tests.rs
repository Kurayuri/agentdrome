use super::{page::Ledger, quota, usage, window::Granularity};
use serde_json::{Value, json};

fn record(id: &str, at: i64, extra: Value) -> Value {
    let mut row = json!({"node":"n","id":id,"at":at,"app":"codex","model":"m","source":"fixture",
            "provider":"p","input":4,"output":3});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    row
}

fn report(records: Vec<Value>, filter: Value) -> Value {
    let mut ledger = Ledger::new(|op, q| {
        assert_eq!(op, "telemetry.history");
        assert!(q.get("group_by").is_none());
        Ok(json!({"records":records,"has_more":false}))
    });
    usage::report(&mut ledger, filter).unwrap()
}

#[test]
fn turn_totals_are_usage_but_not_request_performance_samples() {
    let result = report(
        vec![
            record(
                "turn",
                95,
                json!({"app":"grokbuild","source":"grok_session",
                "latency_ms":150,"status_code":200}),
            ),
            record(
                "one",
                90,
                json!({"app":"grokbuild","source":"proxy",
                "latency_ms":18,"status_code":503}),
            ),
        ],
        json!({"group_by":"app"}),
    );
    assert_eq!(result["total"]["requests"], 2);
    assert_eq!(result["total"]["input"], 8);
    for stats in [&result, &result["groups"][0], &result["trend"][0]] {
        let perf = &stats["performance"];
        assert_eq!(perf["requests"], 1);
        assert_eq!(perf["prompt_model_groups"], 1);
        assert_eq!(perf["failure_rate"], 1.);
        assert_eq!(perf["latency_ms"]["average"], 18.);
    }
}

#[test]
fn performance_uses_detail_denominators_and_keeps_zeroes() {
    let rows = vec![
        record(
            "daily",
            120,
            json!({"end":3600,"requests":50,"success_count":48,"avg_latency_ms":"900"}),
        ),
        record(
            "zero",
            100,
            json!({"latency_ms":0,"first_token_ms":0,"success_count":1}),
        ),
        record(
            "one",
            98,
            json!({"latency_ms":4,"first_token_ms":2,"output":1,"status_code":503}),
        ),
        record(
            "some",
            95,
            json!({"latency_ms":80,"first_token_ms":20,"output":4,"metadata_v2":{"outcome":"cancelled"}}),
        ),
        record(
            "missing",
            94,
            json!({"output":0,"input":0,"metadata_v2":{"tokens_known":false}}),
        ),
        record(
            "flipped",
            93,
            json!({"latency_ms":12,"first_token_ms":44,"metadata_v2":{"outcome":"success"}}),
        ),
    ];
    let result = report(rows, json!({"granularity":"hour"}));
    let perf = &result["performance"];
    assert_eq!(result["total"]["unknown_token_requests"], 1);
    assert_eq!(result["unbucketed"]["requests"], 50);
    assert_eq!(perf["requests"], 5);
    assert_eq!(
        perf["latency_ms"],
        json!({"samples":4,"coverage":0.8,"average":24.})
    );
    assert_eq!(
        perf["interval_ms"],
        json!({"samples":2,"coverage":0.4,"average":10.})
    );
    assert_eq!(perf["failed"], 2);
    assert_eq!(perf["known_status"], 4);
    assert_eq!(perf["failure_rate"], 0.5);
}

#[test]
fn accounts_are_node_local_unless_explicitly_mapped() {
    let mut rows = vec![];
    for n in ["n1", "n2", "n3", "n4"] {
        let mut row = record(
            "local",
            10,
            json!({"node":n,
            "metadata_v2":{"account_ref":"same","evidence":"verified"}}),
        );
        if n == "n1" || n == "n2" {
            row["account_alias"] = json!("shared");
        }
        rows.push(row);
    }
    rows.push(record("unknown", 0, json!({})));
    let r = report(rows, json!({"group_by":"account"}));
    assert_eq!(r["group_count"], 4);
    let groups = r["groups"].as_array().unwrap();
    assert_eq!(groups[0]["filter"], json!({"account_alias":"shared"}));
    assert_eq!(groups[0]["total"]["requests"], 2);
    assert_ne!(groups[1]["filter"]["node"], groups[2]["filter"]["node"]);
    assert!(groups[3]["filter"].is_null());
}

#[test]
fn windows_use_calendar_months_and_mondays_across_offset_and_epoch() {
    const DAY: i64 = 86400;
    assert_eq!(
        Granularity::Day.bounds(0, 480).unwrap(),
        (0, DAY - 8 * 3600)
    );
    assert_eq!(Granularity::Hour.bounds(3599, -330).unwrap(), (1800, 5400));
    assert_eq!(
        Granularity::Week.bounds(4 * DAY, 0).unwrap(),
        (4 * DAY, 11 * DAY)
    );
    // February 2024 in UTC+08:00.
    assert_eq!(
        Granularity::Month.bounds(1709222399, 480).unwrap(),
        (1706716800, 1709222400)
    );
    assert!(Granularity::Day.bounds(i64::MAX, 840).is_err());
}

#[test]
fn refuses_partial_reordered_duplicate_or_mixed_snapshot_pages() {
    let first = record("same", 10, json!({}));
    for second in [
        json!({"records":[],"has_more":true,"snapshot":"a"}),
        json!({"records":[first],"has_more":false,"snapshot":"a"}),
        json!({"records":[record("other",12,json!({}))],"has_more":false,"snapshot":"a"}),
        json!({"records":[record("other",9,json!({}))],"has_more":false,"snapshot":"b"}),
        json!({"records":[record("other",9,json!({}))],"has_more":false}),
    ] {
        let mut ledger = Ledger::new(|_, q| {
            Ok(if q["offset"] == 0 {
                json!({"records":[first],"has_more":true,"snapshot":"a"})
            } else {
                second.clone()
            })
        });
        assert!(usage::report(&mut ledger, json!({})).is_err());
    }
}

fn observation(id: &str, at: i64, percent: f64, reset: i64) -> Value {
    json!({"node":"n","id":id,"at":at,"app":"codex","provider":"native","status":"ok",
        "target_v2":{"id":"t","revision":"r","account_ref":"a","provider_ref":"p"},
        "metrics":[{"key":"week","label":"weekly","percent":percent,"reset_at":reset}]})
}

fn billed(id: &str, at: i64, account: &str, provider: &str) -> Value {
    record(
        id,
        at,
        json!({"metadata_v2":{"account_ref":account,"provider_ref":provider,"evidence":"verified"},
        "cost_kind":"recorded","cost_usd":"0.000000000000000001"}),
    )
}

#[test]
fn cost_is_scoped_to_evidence_and_half_open_reset_window() {
    let mut other_node = billed("another", 115, "a", "p");
    other_node["node"] = json!("elsewhere");
    let mut daily = billed("split", 91, "a", "p");
    daily["end"] = json!(105);
    let mut ledger = Ledger::new(|op, q| {
        assert_eq!(q["from"], 5);
        assert_eq!(q["to"], 121);
        if op == "telemetry.quota" {
            assert!(q.get("channel").is_none());
            assert!(q.get("metric").is_none());
            Ok(
                json!({"observations":[observation("c",120,45.,500),observation("b",100,5.,500),
                      observation("a",10,98.,100)],"has_more":false,"snapshot":"one"}),
            )
        } else {
            assert_eq!(q["channel"], "gateway");
            assert!(q.get("target_id").is_none());
            Ok(
                json!({"records":[other_node,billed("wrong",114,"a","other"),
                billed("other",113,"b","p"),billed("two",110,"a","p"),
                billed("edge",100,"a","p"),billed("one",99,"a","p"),daily,billed("before",8,"a","p")],
                "has_more":false,"snapshot":"one"}),
            )
        }
    });
    let r = quota::report(
        &mut ledger,
        json!({"from":5,"to":121,"target_id":"t","metric":"week","channel":"gateway"}),
    )
    .unwrap();
    let s = &r["series"][0];
    assert_eq!(s["previous"]["cost"]["cost_usd"], "0.000000000000000001");
    assert_eq!(s["previous"]["partial_start"], true);
    assert_eq!(s["current"]["partial_start"], false);
    assert_eq!(s["current"]["cost"]["cost_usd"], "0.000000000000000002");
    assert_eq!(s["current"]["cost"]["requests"], 2);
    assert_eq!(s["current"]["exhausted_at"], 148);
}

#[test]
fn revisions_and_units_do_not_join_and_failed_sample_is_not_a_zero() {
    let mut failure = observation("failure", 66, 0., 0);
    failure["status"] = json!("unavailable");
    failure["metrics"] = json!([]);
    let mut revision = observation("revision", 12, 0., 700);
    revision["target_v2"]["revision"] = json!("old");
    let mut currency = observation("amount", 11, 0., 700);
    currency["metrics"][0]["unit"] = json!("USD");
    let mut ledger = Ledger::new(|op, _| {
        if op == "telemetry.history" {
            return Ok(json!({"records":[],"has_more":false}));
        }
        Ok(
            json!({"observations":[failure,observation("later",65,40.,700),observation("first",25,10.,700),
            revision,currency],"has_more":false}),
        )
    });
    let r = quota::report(&mut ledger, json!({"to":67})).unwrap();
    assert_eq!(r["series_count"], 3);
    assert_eq!(r["failed_observations"], 1);
    let both = r["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["point_count"] == 2)
        .unwrap();
    assert_eq!(both["current"]["reason"], "最近一次观测失败");
    assert!(both["current"]["exhausted_at"].is_null());
}

#[test]
fn scoped_quota_reports_keep_rebinding_boundaries_and_only_matching_totals() {
    let mut swapped = observation("b", 30, 91., 500);
    swapped["target_v2"]["account_ref"] = json!("other");
    swapped["target_v2"]["provider_ref"] = json!("different");
    let mut failure = swapped.clone();
    failure["id"] = json!("b-failed");
    failure["at"] = json!(35);
    failure["status"] = json!("timeout");
    failure["metrics"] = json!([]);
    let mut ledger = Ledger::new(|op, q| {
        if op == "telemetry.history" {
            assert_eq!(q["account_ref"], "a");
            return Ok(
                json!({"records":[billed("later",45,"a","p"), billed("in-gap",35,"a","p"),
                billed("edge",30,"a","p"), billed("first",20,"a","p")],"has_more":false}),
            );
        }
        assert_eq!(q["target_id"], "t");
        assert_eq!(q["node"], "n");
        assert_eq!(q["app"], "codex");
        assert!(q.get("account_ref").is_none() && q.get("provider").is_none());
        Ok(
            json!({"observations":[observation("new",40,10.,500), failure, swapped,
            observation("a2",20,40.,500),observation("a1",10,20.,500)],"has_more":false}),
        )
    });
    let result = quota::report(
        &mut ledger,
        json!({"node":"n","app":"codex","target_id":"t",
        "account_ref":"a","provider":"p","from":0,"to":51}),
    )
    .unwrap();
    assert_eq!(result["series_count"], 2);
    assert_eq!(result["failed_observations"], 0);
    let active = &result["series"][0];
    assert_eq!(active["current"]["cost"]["requests"], 1);
    assert_eq!(active["point_count"], 1);
    let closed = &result["series"][1];
    assert_eq!(closed["replaced_at"], 30);
    assert_eq!(closed["point_count"], 2);
    assert_eq!(closed["previous"]["cost"]["requests"], 1);
    assert!(closed["current"].is_null());
    assert!(!result.to_string().contains("different"));
}

#[test]
fn status_filter_does_not_hide_a_later_failure_from_the_forecast() {
    for failed_last in [true, false] {
        let mut failure = observation(if failed_last { "z" } else { "a" }, 20, 0., 500);
        failure["status"] = json!("timeout");
        failure["metrics"] = json!([]);
        let ok = observation("b", 20, 40., 500);
        let mut observations = vec![failure, ok, observation("first", 10, 20., 500)];
        if !failed_last {
            observations.swap(0, 1);
        }
        let mut ledger = Ledger::new(|op, q| {
            if op == "telemetry.history" {
                return Ok(json!({"records":[],"has_more":false}));
            }
            assert!(q.get("status").is_none());
            Ok(json!({"observations":observations,"has_more":false}))
        });
        let r = quota::report(&mut ledger, json!({"to":21,"status":"ok"})).unwrap();
        assert_eq!(r["failed_observations"], 0);
        let current = &r["series"][0]["current"];
        if failed_last {
            assert_eq!(current["reason"], "最近一次观测失败");
            assert!(current["exhausted_at"].is_null());
        } else {
            assert_eq!(current["exhausted_at"], 50);
        }
        let r = quota::report(&mut ledger, json!({"to":21,"status":"timeout"})).unwrap();
        assert_eq!(r["failed_observations"], 1);
        assert_eq!(r["series_count"], 0);
    }
}
