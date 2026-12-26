use super::*;
use uuid::Uuid;

const A: &str = "12121212-3456-4789-8def-000000000001";
const B: &str = "12121212-3456-4789-8def-000000000002";
const C: &str = "12121212-3456-4789-8def-000000000003";
const D: &str = "12121212-3456-4789-8def-000000000004";

fn snapshot() -> Value {
    let grants = [A, B, C].map(|id| json!({"id":id, "revision":1}));
    let candidates = [A, B, C].map(|id| {
        json!({"id":id, "revision":1, "model":"demo",
        "protocol":"chat", "health":"healthy"})
    });
    json!({"version":1, "fixed":C, "protocol":"chat", "model":"demo", "authorized":grants,
        "candidates":candidates, "now":1000, "attempts":[], "allow_retry":true})
}

fn attempt(id: &str, state: &str) -> Value {
    json!({"id":id, "revision":1, "state":state, "stream_started":false, "possibly_billed":false})
}

fn call(input: Value) -> Call {
    serde_json::from_value(
        json!({"node":"n","local_node":"n","app":"codex","instance":"default",
        "capability":"routing.select","phase":"query","input":input}),
    )
    .unwrap()
}

fn plan(v: &Value, p: Policy) -> Value {
    json!(select(&input::parse("codex", v).unwrap(), p))
}

fn order(plan: &Value) -> Vec<&str> {
    plan["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect()
}

#[test]
fn comparison_uses_the_same_read_only_contract_as_installed_variants() {
    let mut req = call(snapshot());
    req.capability = "routing.compare".into();
    let res = handle(Policy::Fixed, &req).unwrap();
    assert_eq!(res["network"], false);
    assert!(handle(Policy::Ordered, &req).is_err());
    for (i, policy) in [Policy::Fixed, Policy::Ordered, Policy::Weighted]
        .into_iter()
        .enumerate()
    {
        let m = manifest(policy);
        assert!(m.requires.is_empty() && m.permissions.is_empty());
        let cap = m.find("routing.select").unwrap();
        assert_eq!(cap.effect, Effect::Read);
        assert_eq!(cap.visibility, Visibility::Private);
        assert_eq!(cap.input_schema, schema::input());
        assert_eq!(cap.output_schema, schema::plan());
        assert_eq!(
            handle(policy, &call(snapshot())).unwrap(),
            res["policies"][i]
        );
    }
    assert_eq!(order(&res["policies"][0]), [C]);
    assert_eq!(order(&res["policies"][1]), [A, B, C]);
    assert_eq!(
        manifest(Policy::Fixed)
            .find("routing.compare")
            .unwrap()
            .visibility,
        Visibility::Local
    );
    req.node = "elsewhere".into();
    assert!(handle(Policy::Fixed, &req).is_err());
}

#[test]
fn reject_injected_fields_stale_revisions_unknown_routes_and_duplicate_ids() {
    let mut v = snapshot();
    v["attempts"] = json!([attempt(A, "rejected")]);
    for (path, value) in [
        ("/version", json!(2)),
        ("/authorized/0/id", json!(B)),
        ("/candidates/0/id", json!(B)),
        ("/authorized/0/revision", json!(2)),
        ("/candidates/0/id", json!(D)),
        ("/fixed", json!(D)),
        ("/attempts/0/id", json!(D)),
        ("/attempts/0/revision", json!(2)),
        ("/attempts/0/state", json!("private text")),
        (
            "/attempts",
            json!([attempt(A, "unsubmitted"), attempt(A, "rejected")]),
        ),
        ("/protocol", json!("gemini")),
        ("/candidates/0/protocol", json!("unknown")),
        ("/candidates/0/protocol", json!("anthropic")),
        ("/candidates/0/model", json!("different")),
        ("/candidates/0/model", json!("private text")),
    ] {
        let mut invalid = v.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        let err = input::parse("codex", &invalid).err().expect(path);
        assert!(!err.to_string().contains("private"));
    }
    for path in ["", "/candidates/0", "/authorized/0", "/attempts/0"] {
        let mut invalid = v.clone();
        invalid.pointer_mut(path).unwrap()["api_key"] = json!("private text");
        assert!(input::parse("codex", &invalid).is_err());
    }
    for (field, value) in [
        ("weight", json!(0)),
        ("weight", json!(1001)),
        ("quota_percent", json!(-1)),
        ("quota_percent", json!(101)),
        ("last_failure_at", json!(1001)),
        ("health", json!("fine")),
    ] {
        let mut invalid = v.clone();
        invalid["candidates"][0][field] = value;
        assert!(input::parse("codex", &invalid).is_err());
    }
    for field in ["stream_started", "possibly_billed"] {
        let mut invalid = v.clone();
        invalid["attempts"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(input::parse("codex", &invalid).is_err());
    }
    v["session_hash"] = json!("private text");
    assert!(input::parse("codex", &v).is_err());
}

#[test]
fn exact_model_and_protocol_must_match_even_on_the_fixed_route() {
    let mut v = snapshot();
    v["candidates"][2]["model"] = json!("Demo");
    v["candidates"][1]["protocol"] = json!("responses");
    let fixed = plan(&v, Policy::Fixed);
    assert_eq!(fixed["decision"], "stop");
    assert!(order(&fixed).is_empty());
    for p in [Policy::Ordered, Policy::Weighted] {
        let selected = plan(&v, p);
        assert_eq!(order(&selected), [A]);
        assert_eq!(selected["excluded"][0]["reason"], "protocol_mismatch");
        assert_eq!(selected["excluded"][1]["reason"], "model_mismatch");
    }
}

#[test]
fn health_order_and_half_open_boundary_do_not_require_an_active_probe() {
    let mut v = snapshot();
    v["candidates"][0]["health"] = json!("unknown");
    v["candidates"][1]["failures"] = json!(3);
    v["candidates"][1]["last_failure_at"] = json!(941);
    v["candidates"][2]["health"] = json!("unhealthy");
    for p in [Policy::Ordered, Policy::Weighted] {
        let selected = plan(&v, p);
        assert_eq!(order(&selected), [A]);
        assert_eq!(selected["excluded"][0]["reason"], "circuit_open");
        assert_eq!(selected["excluded"][1]["reason"], "unhealthy");
    }
    v["now"] = json!(1001);
    let selected = plan(&v, Policy::Ordered);
    assert_eq!(order(&selected), [B, A]);
    assert_eq!(selected["reason"], "half_open");
    v["candidates"][1]["last_failure_at"] = Value::Null;
    assert_eq!(order(&plan(&v, Policy::Ordered)), [A]);
    v["candidates"][1]["failures"] = json!(2);
    assert_eq!(order(&plan(&v, Policy::Ordered)), [B, A]);
}

#[test]
fn retries_require_explicit_safe_evidence_for_every_attempt() {
    for p in [Policy::Fixed, Policy::Ordered, Policy::Weighted] {
        let mut v = snapshot();
        for state in [
            "unsubmitted",
            "rejected",
            "unknown",
            "submitted",
            "failed",
            "cancelled",
            "success",
        ] {
            v["attempts"] = json!([attempt(A, state)]);
            let can_retry = p != Policy::Fixed && matches!(state, "unsubmitted" | "rejected");
            let result = plan(&v, p);
            assert_eq!(result["decision"], if can_retry { "retry" } else { "stop" });
            assert_eq!(order(&result).is_empty(), !can_retry);
            assert!(!order(&result).contains(&A));
        }
        for flag in ["possibly_billed", "stream_started"] {
            v["attempts"] = json!([attempt(A, "rejected"), attempt(B, "unsubmitted")]);
            v["attempts"][0][flag] = json!(true);
            let result = plan(&v, p);
            assert!(order(&result).is_empty());
            assert_eq!(result["reason"], flag);
        }
        v["attempts"] = json!([
            attempt(A, "rejected"),
            attempt(B, "unsubmitted"),
            attempt(C, "unsubmitted")
        ]);
        assert_eq!(plan(&v, p)["decision"], "stop");
        v["allow_retry"] = json!(false);
        v["attempts"] = json!([attempt(A, "rejected")]);
        assert_eq!(plan(&v, p)["reason"], "retry_not_allowed");
    }
}

#[test]
fn weighted_choice_distinguishes_depleted_missing_and_known_balances() {
    let mut v = snapshot();
    v["candidates"][0]["weight"] = json!(5);
    v["candidates"][0]["quota_percent"] = json!(10);
    v["candidates"][1]["quota_percent"] = Value::Null;
    v["candidates"][2]["quota_percent"] = json!(0);
    assert_eq!(order(&plan(&v, Policy::Weighted)), [B, A]);
    v["candidates"][0]["quota_percent"] = json!(50);
    assert_eq!(order(&plan(&v, Policy::Weighted)), [A, B]);
    // Deterministic request keys exercise the 5:1 configured ratio adjusted
    // by 50% remaining to 2.5:1, with no selection of depleted C.
    let mut normalized = input::parse("codex", &v).unwrap();
    let mut wins = 0;
    for i in 1..=2048 {
        normalized.request_id = Some(Uuid::from_u128(i));
        let chosen = json!(select(&normalized, Policy::Weighted));
        assert!(!order(&chosen).contains(&C));
        wins += usize::from(order(&chosen)[0] == A);
    }
    assert!((1360..1560).contains(&wins), "wins: {wins}");
}

#[test]
fn a_session_is_stable_across_order_request_and_nonzero_quota_changes() {
    let mut v = snapshot();
    let key = "a".repeat(64);
    v["session_hash"] = json!(key);
    let first = plan(&v, Policy::Weighted);
    assert!(!first.to_string().contains(&key));
    let winner = order(&first)[0];
    v["preferred"] = json!({"id":winner,"revision":1});
    v["request_id"] = json!(D);
    v["candidates"].as_array_mut().unwrap().reverse();
    for c in v["candidates"].as_array_mut().unwrap() {
        if c["id"] == winner {
            c["quota_percent"] = json!(1);
        }
    }
    assert_eq!(plan(&v, Policy::Weighted), first);
    v["attempts"] = json!([attempt(winner, "rejected")]);
    let retry = plan(&v, Policy::Weighted);
    assert_eq!(order(&retry), order(&first)[1..]);
    assert_eq!(retry["decision"], "retry");
}

#[test]
fn new_sessions_share_traffic_with_untried_routes_by_remaining_weight() {
    let mut v = snapshot();
    v["candidates"][0]["health"] = json!("unknown");
    v["candidates"][0]["weight"] = json!(10);
    v["candidates"][0]["quota_percent"] = json!(10);
    v["candidates"][2]["quota_percent"] = json!(0);
    assert_eq!(order(&plan(&v, Policy::Ordered)), [B, C, A]);
    let mut input = input::parse("codex", &v).unwrap();
    let mut counts = [0, 0];
    for (i, percent) in [10., 100.].into_iter().enumerate() {
        input.candidates[0].quota_percent = Some(percent);
        for n in 1..=1024 {
            input.session_hash = Some(format!("{n:064x}"));
            let first = json!(select(&input, Policy::Weighted));
            counts[i] += usize::from(order(&first)[0] == A);
            assert!(!order(&first).contains(&C));
        }
    }
    // At equal effective weights A receives about half the sessions. When
    // its balance recovers, the 10:1 configured ratio applies.
    assert!((455..570).contains(&counts[0]), "{counts:?}");
    assert!((900..970).contains(&counts[1]), "{counts:?}");
}

#[test]
fn a_preference_cannot_restore_a_blocked_stale_or_unauthorized_route() {
    let mut v = snapshot();
    v["preferred"] = json!({"id":A,"revision":1});
    assert!(input::parse("codex", &v).is_err());
    v["session_hash"] = json!("a".repeat(64));
    for bad in [
        json!({"id":D,"revision":1}),
        json!({"id":A,"revision":2}),
        json!({"id":A,"revision":1,"extra":true}),
        json!([A, 1]),
        Value::Null,
    ] {
        let mut invalid = v.clone();
        invalid["preferred"] = bad;
        assert!(input::parse("codex", &invalid).is_err());
    }
    for (field, value) in [
        ("quota_percent", json!(0)),
        ("health", json!("unhealthy")),
        ("failures", json!(3)),
    ] {
        let mut blocked = v.clone();
        blocked["candidates"][0][field] = value;
        assert!(!order(&plan(&blocked, Policy::Weighted)).contains(&A));
    }
    v["attempts"] = json!([attempt(B, "rejected")]);
    let on_retry = plan(&v, Policy::Weighted);
    v.as_object_mut().unwrap().remove("preferred");
    assert_eq!(on_retry, plan(&v, Policy::Weighted));
}
