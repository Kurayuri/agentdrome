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
fn discovery_never_initializes_empty_files_or_hides_disputed_apps() -> Result<()> {
    let dir = tempdir()?;
    let req = request("node", "extra", "first");
    for file in ["delivery.db", "gateway.db"] {
        std::fs::File::create(dir.path().join(file))?;
    }
    let mut report = json!({});
    health(dir.path(), &req, &mut report)?;
    assert_eq!(report["gateway_pending"], 0);
    let discover = || crate::queue::destinations(dir.path(), &req);
    assert_eq!(discover()?, json!({"targets":[],"apps":[]}));
    for file in ["delivery.db", "gateway.db"] {
        assert_eq!(dir.path().join(file).metadata()?.len(), 0);
    }
    deliver(dir.path(), &req, |op, _| {
        anyhow::ensure!(op == "telemetry.ingest", "no quote");
        Ok(json!({"inserted":0,"duplicates":0,"updated":0,"conflicts":1}))
    })?;
    assert_eq!(discover()?, json!({"targets":[],"apps":["extra"]}));
    health(dir.path(), &req, &mut report)?;
    assert_eq!(report["gateway_pending"], 1);
    Ok(())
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

#[test]
fn missing_counts_are_forwarded_as_unknown_and_new_fields_are_validated() {
    let mut req = request("node", "codex", "event");
    let row = &mut req.input["record"];
    row["status_code"] = json!(429);
    row["success_count"] = json!(0);
    row["input"] = json!(0);
    row["output"] = json!(0);
    row["tier"] = json!("fast");
    row["tier_source"] = json!("request");
    row["metadata_v2"] = json!({
        "tokens_known":false,"request_tier":"fast","outcome":"failed",
        "evidence":"verified","account_ref":"account","provider_ref":"p","provider_revision":"4"
    });
    let item = measurement(&req).unwrap();
    assert!(!item.tokens_known());
    for (key, value) in [
        ("outcome", json!("success")),
        ("provider_ref", json!("other")),
        ("account_ref", json!("private value")),
        ("response_tier", json!("default")),
        ("prompt", json!("private")),
    ] {
        let mut invalid = req.clone();
        invalid.input["record"]["metadata_v2"][key] = value;
        assert!(measurement(&invalid).is_err());
    }
    let dir = tempdir().unwrap();
    let result = deliver(dir.path(), &req, |op, input| {
        if op == "pricing.quote" {
            anyhow::bail!("no pricing plugin");
        }
        assert_eq!(input["records"][0]["metadata_v2"]["tokens_known"], false);
        assert!(input["records"][0].get("cost_usd").is_none());
        let mut ack = receipt(1);
        ack["data_version"] = json!(2);
        Ok(ack)
    })
    .unwrap();
    assert_eq!(result["inserted"], 1);
}

#[test]
fn require_explicit_v2_receipts_for_observation_and_mixed_batch_replay() {
    let dir = tempdir().unwrap();
    let mut req = request("node", "codex", "fresh");
    req.input["record"]["success_count"] = json!(1);
    req.input["record"]["metadata_v2"] = json!({
        "evidence":"verified","account_ref":"a","provider_ref":"p","provider_revision":"1",
        "outcome":"success","tokens_known":true
    });
    let queued = deliver(dir.path(), &req, |op, input| {
        if op == "pricing.quote" {
            return Ok(input);
        }
        assert_eq!(op, "telemetry.ingest");
        Ok(receipt(1))
    })
    .unwrap();
    assert_eq!(queued["pending"], 1);
    assert_eq!(queued["error"], "upgrade_local_ledger");
    let legacy = request("node", "codex", "older");
    deliver(dir.path(), &legacy, |_, _| anyhow::bail!("offline")).unwrap();
    let mut frozen = Value::Null;
    for version in [json!(1), json!("2"), json!(3), Value::Null, json!(2)] {
        let replay = deliver(dir.path(), &flush(&req), |op, input| {
            assert_eq!(op, "telemetry.ingest");
            assert_eq!(input["records"].as_array().unwrap().len(), 2);
            if frozen.is_null() {
                frozen = input.clone();
            }
            assert_eq!(input, frozen);
            let mut ack = receipt(2);
            ack["data_version"] = version.clone();
            Ok(ack)
        })
        .unwrap();
        let mut status = json!({});
        health(dir.path(), &req, &mut status).unwrap();
        if version == 2 {
            assert_eq!(replay["delivered"], 2);
            assert_eq!(status["gateway_pending"], 0);
            assert!(status.get("gateway_incompatible_nodes").is_none());
        } else {
            assert_eq!(replay["delivered"], 0);
            assert_eq!(status["gateway_pending"], 2);
            assert_eq!(status["gateway_incompatible_nodes"], json!(["node"]));
        }
    }
}
