use super::*;
use serde_json::json;

fn call(input: Value) -> Call {
    serde_json::from_value(
        json!({"node":"n","local_node":"n","app":"codex","instance":"default",
        "capability":"simulation.compare","phase":"query","input":input}),
    )
    .unwrap()
}

fn request(at: i64) -> Value {
    json!({"at":at,"protocol":"chat","model":"base","intent":"code",
        "alternatives":["advanced"],"input":100,"output":25})
}

fn candidate(id: u8) -> Value {
    json!({"id":id,"protocol":"chat","model":"base","health":"healthy","intents":["general"],
        "rates":{"input":"1","output":"2"}})
}

fn fixture() -> Value {
    let mut first = candidate(1);
    first["failures"] = json!(3);
    first["last_failure_at"] = json!(100);
    let mut second = candidate(2);
    second["rates"] = json!({"input":"2","output":"4"});
    let mut third = candidate(3);
    third["model"] = json!("advanced");
    third["intents"] = json!(["code"]);
    third["rates"] = json!({"input":"0.5","output":"2"});
    let mut fourth = third.clone();
    fourth["id"] = json!(4);
    fourth["protocol"] = json!("anthropic");
    let mut next = request(159);
    next["intent"] = json!("general");
    json!({"version":1,"fixed":1,"candidates":[first,second,third,fourth],
        "requests":[request(100),next,request(160)]})
}

fn run(input: Value) -> Value {
    handle(&call(input)).unwrap()["policies"].take()
}

fn routes(policy: &Value) -> Vec<Value> {
    policy["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["provider_id"].clone())
        .collect()
}

#[test]
fn read_only_local_manifest_and_no_production_selector() {
    let m = manifest();
    assert_eq!(m.id, "simulation");
    assert!(m.permissions.is_empty() && m.requires.is_empty());
    assert_eq!(m.capabilities.len(), 1);
    let c = m.find("simulation.compare").unwrap();
    assert_eq!(c.visibility, Visibility::Local);
    assert_eq!(c.effect, Effect::Read);
    let mut req = call(fixture());
    let report = handle(&req).unwrap();
    assert_eq!(report["network"], false);
    assert_eq!(report, handle(&req).unwrap());
    req.local_node.clear();
    assert!(handle(&req).is_err());
    req.local_node = "peer".into();
    assert!(handle(&req).is_err());
    req.local_node = "n".into();
    req.phase = Phase::Apply;
    assert!(handle(&req).is_err());
    req.phase = Phase::Query;
    req.capability = "routing.select".into();
    assert!(handle(&req).is_err());
}

#[test]
fn shares_g04_breaker_and_protocol_checks_and_uses_only_explicit_models() {
    let policies = run(fixture());
    assert_eq!(routes(&policies[0]), [1, 1, 1]);
    assert_eq!(routes(&policies[1]), [2, 2, 1]);
    assert_eq!(routes(&policies[2]), [3, 2, 3]);
    assert_eq!(policies[1]["decisions"][2]["reason"], "half_open");
    assert_eq!(
        policies[1]["decisions"][0]["candidates"][0]["reason"],
        "circuit_open"
    );
    assert_eq!(policies[2]["decisions"][0]["reason"], "intent_match");
    assert_eq!(
        policies[2]["decisions"][0]["candidates"][3]["reason"],
        "protocol_mismatch"
    );
    for (i, total) in ["0.00045", "0.00075", "0.0005"].into_iter().enumerate() {
        assert_eq!(policies[i]["estimated_usd"], total);
        assert_eq!(policies[i]["switches"], i);
        assert_eq!(policies[i]["selected"], 3);
        assert_eq!(policies[i]["unknown_quota_requests"], 3);
        assert_eq!(policies[i]["unknown_requests"], 0);
    }
    let mut input = fixture();
    input["requests"][0]["alternatives"] = json!([]);
    input["candidates"][2]["health"] = json!("unhealthy");
    let decisions = &run(input)[2]["decisions"];
    assert_eq!(decisions[0]["provider_id"], 2);
    assert_eq!(decisions[0]["candidates"][2]["reason"], "model_mismatch");
    assert_eq!(decisions[2]["candidates"][2]["reason"], "unhealthy");
}

#[test]
fn requester_cannot_convert_protocol_or_bypass_the_application() {
    let mut input = fixture();
    input["requests"][1]["protocol"] = json!("responses");
    let policies = run(input.clone());
    for policy in policies.as_array().unwrap() {
        let decision = &policy["decisions"][1];
        assert!(decision["provider_id"].is_null() && decision["estimated_usd"].is_null());
        assert_eq!(decision["reason"], "no_eligible_route");
        assert_eq!(policy["stopped"], 1);
        assert_eq!(policy["selected"], 2);
        assert_eq!(policy["unknown_requests"], 0);
    }
    assert_eq!(policies[1]["switches"], 1);
    assert_eq!(policies[2]["switches"], 0);
    input["requests"] = json!([request(100)]);
    input["requests"][0]["protocol"] = json!("gemini");
    input["candidates"][0]["protocol"] = json!("gemini");
    let mut req = call(input);
    assert!(handle(&req).is_err());
    req.app = "agy".into();
    assert_eq!(handle(&req).unwrap()["policies"][0]["selected"], 1);
    req.app = "other".into();
    assert!(handle(&req).is_err());
}

fn pooled() -> Value {
    let mut a = candidate(1);
    let mut b = candidate(2);
    a["pool_id"] = json!(1);
    b["pool_id"] = json!(2);
    json!({"version":1,"fixed":1,"candidates":[a,b],
        "pools":[{"id":1,"since":0,"spent":0,"remaining":250,"reset_at":1000},
                 {"id":2,"since":0,"spent":0,"remaining":250,"reset_at":1000}],
        "requests":[request(100),request(100),request(200),request(300),request(400)]})
}

#[test]
fn independent_balances_follow_consumption_pace_and_never_overspend_adaptively() {
    let policies = run(pooled());
    for i in 0..2 {
        assert_eq!(routes(&policies[i]), [1, 1, 1, 1, 1]);
        assert_eq!(policies[i]["over_quota_requests"], 3);
        assert_eq!(
            policies[i]["decisions"][0]["candidates"][0]["remaining"],
            250
        );
    }
    let adaptive = &policies[2];
    let decisions = &adaptive["decisions"];
    assert_eq!(
        routes(adaptive),
        json!([1, 2, 1, 2, null]).as_array().unwrap().as_slice()
    );
    assert_eq!(decisions[0]["candidates"][0]["pressure_bps"], 4000);
    assert_eq!(decisions[1]["reason"], "quota_pace");
    assert_eq!(decisions[1]["candidates"][0]["pressure_bps"], 9000);
    assert_eq!(
        decisions[4]["candidates"][0]["reason"],
        "quota_insufficient"
    );
    assert_eq!(adaptive["over_quota_requests"], 0);
    assert_eq!(adaptive["switches"], 3);
    assert_eq!(adaptive["stopped"], 1);
    assert_eq!(adaptive["estimated_usd"], "0.0006");
}

#[test]
fn time_window_speed_beats_absolute_balance_and_expiry_is_not_a_refill() {
    let mut input = pooled();
    input["pools"][0] = json!({"id":1,"since":0,"spent":400,"remaining":600,"reset_at":1000});
    input["pools"][1] = json!({"id":2,"since":0,"spent":50,"remaining":200,"reset_at":150});
    input["requests"] = json!([request(100), request(150), request(1000)]);
    let policy = &run(input)[2];
    let decisions = &policy["decisions"];
    assert_eq!(decisions[0]["provider_id"], 2);
    assert_eq!(decisions[0]["candidates"][1]["pressure_bps"], 334);
    assert_eq!(decisions[1]["candidates"][1]["quota"], "expired");
    assert!(decisions[1]["candidates"][1]["remaining"].is_null());
    assert_eq!(decisions[2]["provider_id"], 1);
    assert_eq!(policy["unknown_quota_requests"], 2);
}

#[test]
fn model_aliases_share_a_pool_and_missing_evidence_does_not_mean_zero() {
    let mut input = pooled();
    input["candidates"][1]["pool_id"] = json!(1);
    input["candidates"][1]["model"] = json!("advanced");
    input["candidates"][1]["intents"] = json!(["code"]);
    input["candidates"]
        .as_array_mut()
        .unwrap()
        .push(candidate(3));
    let decisions = &run(input)[2]["decisions"];
    assert_eq!(decisions[0]["provider_id"], 2);
    assert_eq!(decisions[1]["candidates"][0]["remaining"], 125);
    assert_eq!(decisions[2]["provider_id"], 3);
    assert_eq!(decisions[2]["candidates"][0]["quota"], "insufficient");
    assert_eq!(decisions[2]["candidates"][1]["quota"], "insufficient");
    assert_eq!(decisions[2]["candidates"][2]["quota"], "unknown");
}

#[test]
fn price_four_disjoint_components_and_report_partial_totals_without_rounding() {
    let mut input = fixture();
    input["candidates"][0]["rates"] =
        json!({"input":"0.000000000001","output":"0","cache_read":"1.5","cache_write":"3"});
    input["requests"][0]["input"] = json!(1);
    input["requests"][0]["cache_read"] = json!(3);
    input["requests"][0]["cache_write"] = json!(1);
    let policies = run(input);
    assert_eq!(
        policies[0]["decisions"][0]["estimated_usd"],
        "0.000007500000000001"
    );
    assert_eq!(policies[0]["estimated_usd"], "0.000007500000000201");
    assert_eq!(policies[1]["unknown_requests"], 1);
    assert_eq!(policies[2]["unknown_requests"], 1);
    assert!(policies[2]["decisions"][0]["estimated_usd"].is_null());
    assert_eq!(policies[2]["estimated_usd"], "0.0004");
}

#[test]
fn adaptive_explanations_follow_the_first_differing_priority() {
    let mut input = json!({"version":1,"fixed":1,"candidates":[candidate(1),candidate(2)],
        "pools":[{"id":1,"since":0,"spent":0,"remaining":250,"reset_at":200}],
        "requests":[request(100)]});
    let check = |sample: &Value, id: usize, reason: &str| {
        let decision = &run(sample.clone())[2]["decisions"][0];
        assert_eq!(decision["provider_id"], id);
        assert_eq!(decision["reason"], reason);
        assert_eq!(decision["candidates"][id - 1]["reason"], reason);
        assert_eq!(
            decision["candidates"][2 - id]["reason"],
            format!("lost_on_{reason}")
        );
    };
    check(&input, 1, "candidate_order");
    input["candidates"][0]["model"] = json!("advanced");
    check(&input, 2, "model_preference");
    input["candidates"][0]["pool_id"] = json!(1);
    check(&input, 1, "known_quota");
    input["pools"][0]["remaining"] = json!(200);
    check(&input, 2, "quota_pace");
    input["candidates"][0]["intents"] = json!(["code"]);
    check(&input, 1, "intent_match");
    input["candidates"][0]["health"] = json!("unknown");
    check(&input, 2, "known_health");
}

#[test]
fn missing_rates_and_explicit_zero_are_different() {
    let mut input =
        json!({"version":1,"fixed":1,"candidates":[candidate(1)],"requests":[request(100)]});
    input["candidates"][0]["rates"] = json!(null);
    let unknown = run(input.clone());
    input["candidates"][0]["rates"] = json!({"input":"0","output":"0"});
    let free = run(input);
    for i in 0..3 {
        assert_eq!(unknown[i]["estimated_usd"], "0");
        assert_eq!(unknown[i]["unknown_requests"], 1);
        assert!(unknown[i]["decisions"][0]["estimated_usd"].is_null());
        assert_eq!(free[i]["unknown_requests"], 0);
        assert_eq!(free[i]["decisions"][0]["estimated_usd"], "0");
    }
}

#[test]
fn reject_untrusted_input_without_echo() {
    let input = pooled();
    for (path, replacement) in [
        ("/version", json!(2)),
        ("/fixed", json!(3)),
        ("/candidates/0/id", json!(2)),
        ("/candidates/1/id", json!(9)),
        ("/pools/1/id", json!(1)),
        ("/candidates/0/pool_id", json!(3)),
        ("/pools/0/since", json!(101)),
        ("/pools/1/spent", json!(-1)),
        ("/requests/2/at", json!(90)),
        ("/requests/0/alternatives", json!(["base"])),
        ("/requests/1/intent", json!("private text")),
        ("/requests/1/intent", json!({"code":null})),
        ("/candidates/1/intents", json!([{"general":null}])),
        ("/requests/2/model", json!("private text")),
        ("/requests/2/input", json!(1000000001)),
        ("/candidates/0/health", json!("private text")),
        ("/candidates/0/rates/input", json!("1.2345678901234")),
        ("/candidates/0/rates/input", json!("-1")),
        ("/candidates/0/intents", json!(["code", "code"])),
        ("/candidates/0/rates", json!({"api_key":"private text"})),
        ("/requests", json!(vec![request(100); 129])),
    ] {
        let mut bad = input.clone();
        *bad.pointer_mut(path).unwrap() = replacement;
        let error = handle(&call(bad)).unwrap_err().to_string();
        assert!(!error.contains("private text"), "{path}");
    }
}
