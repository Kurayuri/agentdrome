use super::*;
use tempfile::tempdir;

fn request(node: &str, app: &str, id: &str) -> Call {
    serde_json::from_value(json!({
        "node":node, "role":"hub", "app":app, "instance":"default", "phase":"apply",
        "capability":"telemetry.observe",
        "input":{"record":{"id":format!("gateway:{id}"),"app":app,"at":100,"model":"m",
            "provider":"p","input":8,"output":2,"source":"gateway","status_code":200}}
    }))
    .unwrap()
}

fn flush(req: &Call) -> Call {
    let mut next = req.clone();
    next.capability = "telemetry.flush".into();
    next.input = json!({});
    next
}

fn receipt(count: usize) -> Value {
    json!({"inserted":count,"duplicates":0,"updated":0,"conflicts":0})
}

#[test]
fn reject_non_metering_fields_or_node_calls_before_touching_disk() {
    let dir = tempdir().unwrap();
    let mut bad = request("a", "codex", "r");
    bad.input["record"]["prompt"] = json!("private text");
    assert!(deliver(dir.path(), &bad, |_, _| panic!()).is_err());
    let mut node = request("a", "codex", "r");
    node.role = Role::Node;
    assert!(deliver(dir.path(), &node, |_, _| panic!()).is_err());
    assert!(deliver(dir.path(), &flush(&node), |_, _| panic!()).is_err());
    let mut preview = request("a", "codex", "r");
    preview.phase = Phase::Preview;
    assert!(deliver(dir.path(), &preview, |_, _| panic!()).is_err());
    assert!(!dir.path().join("gateway.db").exists());
}

#[test]
fn retry_freezes_the_quote_and_preserves_each_original_node_and_app() {
    let dir = tempdir().unwrap();
    let a = request("a", "codex", "same");
    let b = request("b", "codex", "same");
    let c = request("a", "agy", "same");
    for req in [&a, &b, &c] {
        let r = deliver(dir.path(), req, |op, mut input| {
            if op == "pricing.quote" {
                input["records"][0]["cost_kind"] = json!("estimate");
                input["records"][0]["cost_usd"] = json!("0.0025");
                return Ok(input);
            }
            anyhow::bail!("unavailable")
        })
        .unwrap();
        assert_eq!(r["status"], "queued");
        assert_eq!(r["pending"], 1);
    }
    let again = deliver(dir.path(), &a, |op, _| {
        assert_eq!(op, "telemetry.ingest");
        Ok(receipt(0))
    })
    .unwrap();
    assert_eq!(again["pending"], 1);
    let mut claimed = a.clone();
    claimed.input["record"]["input"] = json!(1);
    assert!(deliver(dir.path(), &claimed, |_, _| panic!()).is_err());
    let mut status = json!({});
    health(dir.path(), &a, &mut status).unwrap();
    assert_eq!(status["gateway_pending"], 2);
    assert_eq!(status["gateway_pending_by_node"], json!({"a":1,"b":1}));
    let replay = deliver(dir.path(), &flush(&a), |op, input| {
        assert_eq!(op, "telemetry.ingest");
        assert_eq!(input["records"][0]["cost_usd"], "0.0025");
        Ok(json!({"inserted":0,"duplicates":1,"updated":0,"conflicts":0}))
    })
    .unwrap();
    assert_eq!(replay["delivered"], 1);
    assert_eq!(replay["pending"], 0);
    assert_eq!(
        deliver(dir.path(), &flush(&a), |_, _| panic!()).unwrap()["attempted"],
        0
    );
    health(dir.path(), &b, &mut status).unwrap();
    assert_eq!(status["gateway_pending_by_node"], json!({"b":1}));
    health(dir.path(), &c, &mut status).unwrap();
    assert_eq!(status["gateway_pending_by_node"], json!({"a":1}));
    let mut node = b.clone();
    node.role = Role::Node;
    health(dir.path(), &node, &mut status).unwrap();
    assert_eq!(status["gateway_pending_by_node"], json!({}));
    assert_eq!(status["gateway_pending"], 0);
}

#[test]
fn recover_before_pricing_and_bound_one_flush_to_one_batch() {
    let dir = tempdir().unwrap();
    let req = request("a", "codex", "r");
    // Simulate termination after a durable observation and before the quote.
    let db = Connection::open(dir.path().join("gateway.db")).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    for i in 0..=LIMIT {
        let record = measurement(&request("a", "codex", &i.to_string())).unwrap();
        pending(&db, &req, Some(&record)).unwrap();
    }
    drop(db);
    let call = flush(&req);
    let mut methods = vec![];
    let result = deliver(dir.path(), &call, |op, input| {
        methods.push(op.to_owned());
        assert_eq!(input["records"].as_array().unwrap().len(), LIMIT);
        if op == "pricing.quote" {
            Ok(input)
        } else {
            Ok(receipt(LIMIT))
        }
    })
    .unwrap();
    assert_eq!(methods, ["pricing.quote", "telemetry.ingest"]);
    assert_eq!(result["delivered"], LIMIT);
    assert_eq!(result["pending"], 1);
    deliver(dir.path(), &call, |op, input| {
        if op == "pricing.quote" {
            Ok(input)
        } else {
            Ok(json!({"inserted":0,"duplicates":0,"updated":0,"conflicts":1}))
        }
    })
    .unwrap();
    deliver(dir.path(), &req, |op, input| {
        if op == "pricing.quote" {
            Ok(input)
        } else {
            anyhow::bail!("down")
        }
    })
    .unwrap();
    let isolated = deliver(dir.path(), &call, |op, input| {
        assert_eq!(op, "telemetry.ingest");
        assert_eq!(input["records"].as_array().unwrap().len(), 1);
        assert_eq!(input["records"][0]["id"], "gateway:r");
        Ok(receipt(1))
    })
    .unwrap();
    assert_eq!(isolated["pending"], 1);
}
