use super::*;
use agentdrome_plugin_sdk::Role;
use tempfile::tempdir;
mod retry;

fn target(app: &str, role: Role) -> Call {
    Call {
        capability: "telemetry.sync".to_owned(),
        node: "node".into(),
        app: app.into(),
        instance: "default".into(),
        input: json!({}),
        phase: Phase::Apply,
        preview: None,
        local_node: "node".into(),
        hub_id: Some("hub-1".to_string()),
        role,
    }
}

fn page(app: &str, n: u64, more: bool) -> Value {
    json!({"records":[{"id":format!("s:{n}"),"app":app,"provider":"native","model":"m","at":n,
        "input":71,"output":9,"source":"session"}],"cursor":format!("batch-{n}"),"has_more":more})
}

fn quota(app: &str, id: &str) -> Value {
    json!({"id":id,"app":app,"at":1430,"provider":"n","status":"ok","metrics":[{"key":"week","label":"Weekly","percent":12.5}]})
}

fn ack() -> Value {
    json!({"inserted":1,"duplicates":0,"conflicts":0,"updated":0})
}

mod current_quota;

#[test]
fn no_side_effects_on_preview_and_no_remote_queue_on_standalone() {
    let dir = tempdir().unwrap();
    let mut call = target("codex", Role::Standalone);
    call.phase = Phase::Preview;
    let mut ctx = Context::for_test(dir.path());
    assert_eq!(handle(&mut ctx, &call).unwrap()["quota"], true);
    assert!(!dir.path().join("delivery.db").exists());
    call.phase = Phase::Apply;
    let mut q = Queue::open(dir.path(), &call).unwrap();
    let result = collect::sync(&mut q, true, false, |method, input| {
        Ok(match method {
            "usage.collect" => page("codex", 1, false),
            "pricing.quote" => input,
            "telemetry.ingest" => ack(),
            _ => panic!("unexpected call {method}"),
        })
    })
    .unwrap();
    assert_eq!(result["status"], "ok");
    assert_eq!(result["pending"], 0);
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("batch-1"));
    assert!(q.health().unwrap()["last_success"].is_number());
}

#[test]
fn offline_replay_and_ack_are_per_app_per_lane_and_in_order() {
    let dir = tempdir().unwrap();
    let node = target("codex", Role::Node);
    let mut q = Queue::open(dir.path(), &node).unwrap();
    let result = collect::sync(&mut q, true, true, |method, input| {
        Ok(match method {
            "usage.collect" => {
                if input["cursor"].is_null() {
                    page("codex", 1, true)
                } else {
                    page("codex", 2, false)
                }
            }
            "pricing.quote" => input,
            "quota.collect" => quota("codex", "q1"),
            "telemetry.ingest" => ack(),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(result["pending"], 3);
    let first = q.pending("usage").unwrap();
    let digest = first["digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        q.ack("usage", first["id"].as_i64().unwrap() + 1, digest, true)
            .is_err()
    );
    drop(q);
    let q = Queue::open(dir.path(), &node).unwrap();
    assert_eq!(first, q.pending("usage").unwrap());
    let other = Queue::open(dir.path(), &target("agy", Role::Node)).unwrap();
    assert_eq!(other.count().unwrap(), 0);
    let quota_head = q.pending("quota").unwrap();
    let quota_id = quota_head["id"].as_i64().unwrap();
    let quota_digest = quota_head["digest"].as_str().unwrap();
    assert!(other.ack("quota", quota_id, quota_digest, true).is_err());
    assert!(q.ack("quota", quota_id, digest, true).is_err());
    q.ack("quota", quota_id, quota_digest, true).unwrap();
    assert!(q.ack("quota", quota_id, quota_digest, true).is_err());
    assert_eq!(q.count().unwrap(), 2);
    let id = first["id"].as_i64().unwrap();
    q.ack("usage", id, digest, false).unwrap();
    assert_eq!(q.count().unwrap(), 2);
    q.ack("usage", id, digest, true).unwrap();
    let last = q.pending("usage").unwrap();
    assert_eq!(last["batch"]["records"][0]["id"], "s:2");
    q.ack(
        "usage",
        last["id"].as_i64().unwrap(),
        last["digest"].as_str().unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(q.pending("usage").unwrap(), json!({"id":null}));
}

#[test]
fn local_rejection_does_not_commit_cursor_or_regenerate_quota() {
    let dir = tempdir().unwrap();
    let node = target("agy", Role::Node);
    let mut q = Queue::open(dir.path(), &node).unwrap();
    let result = collect::sync(&mut q, true, true, |method, input| {
        Ok(match method {
            "usage.collect" => page("agy", 1, false),
            "pricing.quote" => input,
            "quota.collect" => quota("agy", "original"),
            "telemetry.ingest" => json!({"inserted":0,"duplicates":0,"conflicts":0,"updated":0}),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(result["status"], "failed");
    assert!(q.state("usage").unwrap().0.is_none());
    assert_eq!(q.count().unwrap(), 0);
    drop(q);
    let mut q = Queue::open(dir.path(), &node).unwrap();
    let result = collect::sync(&mut q, true, true, |method, _| {
        assert_eq!(method, "telemetry.ingest");
        Ok(json!({"duplicates":1,"inserted":0,"updated":0,"conflicts":0}))
    })
    .unwrap();
    assert_eq!(result["pending"], 2);
    assert_eq!(
        q.pending("quota").unwrap()["batch"]["observations"][0]["id"],
        "original"
    );
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("batch-1"));
    assert!(q.health().unwrap()["last_error"].is_null());
}

#[test]
fn conflicting_usage_is_visible_and_the_exact_batch_is_retained() {
    let dir = tempdir().unwrap();
    let mut q = Queue::open(dir.path(), &target("codex", Role::Node)).unwrap();
    let r = collect::sync(&mut q, true, false, |method, input| {
        Ok(match method {
            "usage.collect" => page("codex", 3, false),
            "pricing.quote" => input,
            "telemetry.ingest" => json!({"inserted":0,"updated":0,"duplicates":0,"conflicts":1}),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(r["status"], "failed");
    assert_eq!(r["usage"]["conflicts"], 1);
    assert_eq!(r["pending"], 0);
    let (cursor, staged) = q.state("usage").unwrap();
    assert!(cursor.is_none());
    assert_eq!(staged.unwrap().batch["records"][0]["id"], "s:3");
    assert_eq!(
        q.health().unwrap()["usage"]["last_error"],
        "usage_ingest_conflict"
    );
}

#[test]
fn usage_is_bounded_and_quota_failure_does_not_block_it() {
    let dir = tempdir().unwrap();
    let mut q = Queue::open(dir.path(), &target("codex", Role::Node)).unwrap();
    let mut n = 0;
    let result = collect::sync(&mut q, true, true, |method, input| {
        Ok(match method {
            "usage.collect" => {
                n += 1;
                page("codex", n, true)
            }
            "pricing.quote" => input,
            "quota.collect" => anyhow::bail!("SENSITIVE_DETAIL"),
            "telemetry.ingest" => ack(),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(result["status"], "partial");
    assert_eq!(result["usage"]["has_more"], true);
    assert_eq!(n as usize, collect::MAX_PAGES);
    assert_eq!(result["pending"], collect::MAX_PAGES);
    assert!(3 * n + 2 <= 256);
    assert_eq!(q.health().unwrap()["usage"]["has_more"], true);
    assert!(!result.to_string().contains("SENSITIVE_DETAIL"));
    assert_eq!(q.health().unwrap()["last_error"], "quota_unavailable");
}

#[test]
fn only_acknowledged_usage_advances_the_progress_indicator() {
    let dir = tempdir().unwrap();
    let setup = target("codex", Role::Standalone);
    let mut q = Queue::open(dir.path(), &setup).unwrap();
    collect::sync(&mut q, false, true, |method, _| match method {
        "quota.collect" => Ok(quota("codex", "test")),
        "telemetry.ingest" => Ok(ack()),
        _ => panic!("usage not requested"),
    })
    .unwrap();
    let health = q.health().unwrap();
    assert!(health["last_success"].is_number());
    assert_eq!(health["usage"], json!({}));
    let mut i = 0;
    let r = collect::sync(&mut q, true, false, |method, input| match method {
        "usage.collect" => {
            i += 1;
            let mut p = page("codex", i, i == 1);
            p["remaining"] = json!(2 - i);
            p["deferred"] = json!(1);
            Ok(p)
        }
        "pricing.quote" => Ok(input),
        "telemetry.ingest" if i == 1 => Ok(ack()),
        "telemetry.ingest" => anyhow::bail!("unconfirmed"),
        _ => panic!(),
    })
    .unwrap();
    assert_eq!(r["status"], "partial");
    assert_eq!(r["usage"]["remaining"], 1);
    drop(q);
    let mut q = Queue::open(dir.path(), &setup).unwrap();
    let u = &q.health().unwrap()["usage"];
    assert!(u["last_success"].is_number());
    assert_eq!(u["last_error"], "usage_ingest_failed");
    assert_eq!(u["remaining"], 1);
    assert_eq!(u["has_more"], true);
    assert_eq!(u["deferred"], 1);
    collect::sync(&mut q, true, false, |method, _| {
        assert_eq!(method, "telemetry.ingest");
        Ok(ack())
    })
    .unwrap();
    let u = &q.health().unwrap()["usage"];
    assert!(u["last_error"].is_null());
    assert_eq!(u["has_more"], false);
    assert_eq!(u["remaining"], 0);
    assert_eq!(u["deferred"], 1);
}

#[test]
fn an_old_queue_can_be_read_without_migration_and_resume_its_staged_batch() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("delivery.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "CREATE TABLE lanes(node TEXT,app TEXT,lane TEXT,cursor TEXT,staged TEXT,
        last_success INTEGER,last_error TEXT,checked INTEGER,PRIMARY KEY(node,app,lane));
        CREATE TABLE outbox(id INTEGER PRIMARY KEY,node TEXT,app TEXT,lane TEXT,body TEXT,hub_id TEXT);",
    )
    .unwrap();
    // The 0.1.0 commit compares the original serialized attempt exactly.
    let body = r#"{"cursor":"page2","batch":{"records":[]},"count":0,"more":false,"deferred":0}"#;
    db.execute(
        "INSERT INTO lanes VALUES ('node','codex','usage','page1',?1,123,NULL,123)",
        [body],
    )
    .unwrap();
    let mut setup = target("codex", Role::Standalone);
    setup.phase = Phase::Query;
    let q = Queue::open(dir.path(), &setup).unwrap();
    let status = q.health().unwrap();
    assert_eq!(status["usage"]["last_success"], 123);
    assert!(status["usage"]["has_more"].is_null());
    assert!(db.prepare("SELECT * FROM usage_progress").is_err());
    drop(q);
    setup.phase = Phase::Apply;
    let mut q = Queue::open(dir.path(), &setup).unwrap();
    collect::sync(&mut q, true, false, |method, _| {
        assert_eq!(method, "telemetry.ingest");
        Ok(json!({"inserted":0,"duplicates":0,"updated":0,"conflicts":0}))
    })
    .unwrap();
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("page2"));
    assert_eq!(q.health().unwrap()["usage"]["has_more"], false);
    db.execute("UPDATE lanes SET cursor='page3'", []).unwrap();
    assert!(q.health().unwrap()["usage"]["has_more"].is_null());
}

#[test]
fn re_pairing_does_not_redirect_pending_or_interrupted_uploads() {
    let dir = tempdir().unwrap();
    let original = target("codex", Role::Node);
    let mut replacement = original.clone();
    replacement.hub_id = Some("hub-2".into());
    let mut first = Queue::open(dir.path(), &original).unwrap();
    let collected = collect::sync(&mut first, true, true, |method, input| {
        Ok(match method {
            "usage.collect" => page("codex", 1, false),
            "pricing.quote" => input,
            "quota.collect" => quota("codex", "old"),
            "telemetry.ingest" if input["records"].is_array() => ack(),
            "telemetry.ingest" => anyhow::bail!("interrupted"),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(collected["status"], "partial");
    let old = first.pending("usage").unwrap();
    drop(first);
    let mut second = Queue::open(dir.path(), &replacement).unwrap();
    collect::sync(&mut second, false, true, |method, _| {
        assert_eq!(method, "telemetry.ingest");
        Ok(ack())
    })
    .unwrap();
    assert_eq!(second.health().unwrap()["paused"], 2);
    assert_eq!(
        second.health().unwrap()["last_error"],
        "hub_binding_changed"
    );
    assert_eq!(second.pending("usage").unwrap()["id"], Value::Null);
    assert_eq!(second.pending("quota").unwrap()["id"], Value::Null);
    assert!(
        second
            .ack(
                "usage",
                old["id"].as_i64().unwrap(),
                old["digest"].as_str().unwrap(),
                true
            )
            .is_err()
    );
    collect::sync(&mut second, true, false, |method, input| {
        Ok(match method {
            "usage.collect" => page("codex", 2, false),
            "pricing.quote" => input,
            "telemetry.ingest" => ack(),
            _ => panic!(),
        })
    })
    .unwrap();
    let new = second.pending("usage").unwrap();
    assert_eq!(new["batch"]["records"][0]["id"], "s:2");
    let id = new["id"].as_i64().unwrap();
    assert!(
        second
            .ack("usage", id, old["digest"].as_str().unwrap(), true)
            .is_err()
    );
    second
        .ack("usage", id, new["digest"].as_str().unwrap(), true)
        .unwrap();
    assert_eq!(second.count().unwrap(), 2);
    drop(second);
    let again = Queue::open(dir.path(), &original).unwrap();
    assert_eq!(again.pending("usage").unwrap(), old);
    assert_eq!(
        again.pending("quota").unwrap()["batch"]["observations"][0]["id"],
        "old"
    );
    assert_eq!(again.health().unwrap()["paused"], 0);
}

#[test]
fn no_binding_means_local_only_even_when_paired_later() {
    let dir = tempdir().unwrap();
    let mut unbound = target("codex", Role::Node);
    unbound.hub_id = None;
    let mut q = Queue::open(dir.path(), &unbound).unwrap();
    let local = collect::sync(&mut q, true, false, |method, input| {
        Ok(match method {
            "usage.collect" => page("codex", 1, false),
            "pricing.quote" => input,
            "telemetry.ingest" => ack(),
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(local["status"], "ok");
    assert_eq!(local["pending"], 0);
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("batch-1"));
    let paired = Queue::open(dir.path(), &target("codex", Role::Node)).unwrap();
    assert_eq!(paired.pending("usage").unwrap(), json!({"id":null}));
}

#[test]
fn old_unbound_outbox_is_never_adopted_implicitly() {
    let dir = tempdir().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("delivery.db")).unwrap();
    db.execute_batch("CREATE TABLE outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, node TEXT NOT NULL, app TEXT NOT NULL, lane TEXT NOT NULL, body TEXT NOT NULL);
        INSERT INTO outbox(node,app,lane,body) VALUES ('node','codex','usage','{}');").unwrap();
    drop(db);
    let mut call = target("codex", Role::Node);
    for phase in [Phase::Query, Phase::Apply] {
        call.phase = phase;
        let q = Queue::open(dir.path(), &call).unwrap();
        assert_eq!(q.count().unwrap(), 1);
        assert_eq!(q.pending("usage").unwrap(), json!({"id":null}));
    }
}

#[test]
fn only_hub_observations_enter_the_measured_channel() {
    let dir = tempdir().unwrap();
    let mut req = target("codex", Role::Hub);
    req.capability = "telemetry.observe".into();
    req.input = json!({"record":{"id":"gateway:r","app":"codex","model":"demo","provider":"p",
        "source":"gateway","at":100,"input":10,"output":2,"tier":"priority",
        "tier_source":"response","first_token_ms":0,"status_code":200}});
    let mut calls = vec![];
    let reply = gateway::deliver(dir.path(), &req, |name, mut input| {
        calls.push(name.to_owned());
        match name {
            "pricing.quote" => {
                input["records"][0]["cost_usd"] = json!("0.001");
                input["records"][0]["cost_kind"] = json!("estimate");
                Ok(input)
            }
            "telemetry.ingest" => {
                assert_eq!(input["records"][0]["cost_usd"], "0.001");
                assert_eq!(input["records"][0]["tier_source"], "response");
                assert_eq!(input["records"][0]["first_token_ms"], 0);
                Ok(ack())
            }
            _ => panic!(),
        }
    })
    .unwrap();
    assert_eq!(calls, ["pricing.quote", "telemetry.ingest"]);
    assert_eq!(reply["inserted"], 1);
    gateway::deliver(dir.path(), &req, |name, input| {
        if name == "pricing.quote" {
            anyhow::bail!("catalog unavailable")
        }
        assert_eq!(input["records"][0]["cost_kind"], "unknown");
        Ok(ack())
    })
    .unwrap();
    req.role = Role::Node;
    assert!(gateway::deliver(dir.path(), &req, |_, _| panic!()).is_err());
    req.role = Role::Hub;
    req.input["record"]["source"] = json!("codex_session");
    assert!(gateway::deliver(dir.path(), &req, |_, _| panic!()).is_err());
}

#[test]
fn frozen_v1_staging_retry_and_outbox_proof_are_byte_exact() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../crates/metrics/tests/v1.json")).unwrap();
    let d = tempdir().unwrap();
    let mut c = target("codex", Role::Node);
    c.node = "source".into();
    c.hub_id = Some("original-hub".into());
    let mut q = Queue::open(d.path(), &c).unwrap();
    let db = rusqlite::Connection::open(d.path().join("delivery.db")).unwrap();
    db.execute(
        "INSERT INTO lanes(node,app,lane,staged) VALUES ('source','codex','usage',?1)",
        [fixture["staged"].as_str().unwrap()],
    )
    .unwrap();
    let (_, item) = q.state("usage").unwrap();
    q.commit("usage", &item.unwrap()).unwrap();
    let pending = q.pending("usage").unwrap();
    assert_eq!(pending, fixture["pending"]);
    assert_eq!(
        q.ack("usage", 1, pending["digest"].as_str().unwrap(), true)
            .unwrap(),
        fixture["ack"]
    );
}

#[test]
fn quarantine_replays_only_identified_conflicts_and_keeps_the_original_hub() {
    let dir = tempdir().unwrap();
    let mut c = target("sample", Role::Node);
    let mut q = Queue::open(dir.path(), &c).unwrap();
    let result=collect::sync(&mut q,true,false,|name,input|{
        Ok(match name {
            "usage.collect"=>{
                let mut out=page("sample",1,false);
                out["records"].as_array_mut().unwrap().push(page("sample",2,false)["records"][0].clone());
                out
            }
            "pricing.quote"=>input,
            "telemetry.ingest"=>json!({"inserted":1,"duplicates":0,"updated":0,"conflicts":1,"conflict_indices":[1]}),
            _=>panic!()
        })
    }).unwrap();
    assert_eq!(result["status"], "partial");
    assert_eq!(result["usage"]["records"], 1);
    assert_eq!(q.health().unwrap()["quarantined"], 1);
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("batch-1"));
    let first = q.pending("usage").unwrap();
    assert_eq!(first["batch"]["records"].as_array().unwrap().len(), 1);
    assert_eq!(first["batch"]["records"][0]["id"], "s:1");
    q.ack(
        "usage",
        first["id"].as_i64().unwrap(),
        first["digest"].as_str().unwrap(),
        true,
    )
    .unwrap();
    drop(q);
    c.hub_id = Some("new-hub".into());
    let mut q = Queue::open(dir.path(), &c).unwrap();
    assert_eq!(q.conflicts(0).unwrap()["conflicts"][0]["event"], "s:2");
    c.phase = Phase::Preview;
    c.preview = Some(q.retry(1, &c, &mut |_, _| panic!()).unwrap());
    c.phase = Phase::Apply;
    assert!(q.retry(1, &c, &mut |_, _| anyhow::bail!("no ack")).is_err());
    for invalid in [json!([0]), json!(null), json!({"position":0})] {
        let mut receipt = ack();
        receipt["conflict_indices"] = invalid;
        assert!(q.retry(1, &c, &mut |_, _| Ok(receipt.clone())).is_err());
        assert_eq!(q.count().unwrap(), 0);
    }
    assert_eq!(q.health().unwrap()["quarantined"], 1);
    q.retry(1, &c, &mut |name, input| {
        assert_eq!(name, "telemetry.ingest");
        assert_eq!(input["records"][0]["id"], "s:2");
        let mut receipt = ack();
        receipt["conflict_indices"] = json!([]);
        Ok(receipt)
    })
    .unwrap();
    assert_eq!(q.health().unwrap()["quarantined"], 0);
    assert_eq!(q.health().unwrap()["paused"], 1);
    assert!(q.pending("usage").unwrap()["id"].is_null());
    let orig = Queue::open(dir.path(), &target("sample", Role::Node)).unwrap();
    assert_eq!(
        orig.pending("usage").unwrap()["batch"]["records"][0]["id"],
        "s:2"
    );
}

#[test]
fn replay_and_conflict_may_overlap_without_dropping_other_uploads() {
    let dir = tempdir().unwrap();
    let mut c = target("sample", Role::Node);
    let mut q = Queue::open(dir.path(), &c).unwrap();
    q.comparison = Comparison::Available;
    let mut staged = Value::Null;
    let result = collect::sync(&mut q, true, false, |name, input| {
        Ok(match name {
            "usage.collect" => {
                let mut out = page("sample", 4, false);
                out["records"] = Value::Array(
                    (1..=4)
                        .map(|n| page("sample", n, false)["records"][0].clone())
                        .collect(),
                );
                out
            }
            "pricing.quote" => input,
            "telemetry.compare" => json!({"replayed":[0,2],"unchanged":2}),
            "telemetry.ingest" => {
                staged = input;
                json!({"inserted":1,"duplicates":1,"updated":0,
                       "conflicts":2,"conflict_indices":[0,1]})
            }
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(result["status"], "partial");
    assert_eq!(q.state("usage").unwrap().0.as_deref(), Some("batch-4"));
    let conflicts = q.conflicts(0).unwrap();
    let conflicts = conflicts["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 2);
    let pending = q.pending("usage").unwrap();
    let expected = |pos: usize| json!({"records":[staged["records"][pos]]});
    assert_eq!(pending["batch"], expected(3));
    q.ack("usage", 1, pending["digest"].as_str().unwrap(), true)
        .unwrap();
    for pos in [0, 1] {
        let conflict = conflicts.iter().find(|row| row["position"] == pos).unwrap();
        let id = conflict["id"].as_i64().unwrap();
        c.phase = Phase::Preview;
        let mut compare = |name: &str, batch: Value| {
            assert_eq!(name, "telemetry.compare");
            assert_eq!(pos, 1);
            assert_eq!(batch, expected(pos as usize));
            Ok(json!({"higher_revisions":0}))
        };
        c.preview = Some(q.retry(id, &c, &mut compare).unwrap());
        c.phase = Phase::Apply;
        q.retry(id, &c, &mut |name, batch| {
            if name == "telemetry.compare" {
                return compare(name, batch);
            }
            assert_eq!(name, "telemetry.ingest");
            assert_eq!(batch, expected(pos as usize));
            Ok(ack())
        })
        .unwrap();
        // The former replay needs local reconciliation only. The other
        // corrected row must still be sent to the original destination.
        assert_eq!(q.count().unwrap(), pos);
    }
    assert_eq!(q.health().unwrap()["quarantined"], 0);
    let retried = q.pending("usage").unwrap();
    assert_eq!(retried["batch"], expected(1));
    q.ack("usage", 2, retried["digest"].as_str().unwrap(), true)
        .unwrap();
    assert_eq!(q.count().unwrap(), 0);
}

#[test]
fn ambiguous_or_invalid_ack_never_moves_the_cursor() {
    for indices in [json!([]), json!([1]), json!([0, 0])] {
        let dir = tempdir().unwrap();
        let mut q = Queue::open(dir.path(), &target("sample", Role::Node)).unwrap();
        let _ = collect::sync(&mut q, true, false, |name, input| {
            Ok(match name {
                "usage.collect" => page("sample", 1, false),
                "pricing.quote" => input,
                "telemetry.ingest" => {
                    json!({"inserted":0,"duplicates":0,"updated":0,"conflicts":1,"conflict_indices":indices})
                }
                _ => panic!(),
            })
        });
        let (cursor, staged) = q.state("usage").unwrap();
        assert!(cursor.is_none() && staged.is_some());
        assert_eq!(q.health().unwrap()["quarantined"], 0);
        assert_eq!(q.count().unwrap(), 0);
    }
}

#[test]
fn generation_change_rewinds_before_committing_and_does_not_advance_on_old_receiver() {
    let dir = tempdir().unwrap();
    let mut q = Queue::open(dir.path(), &target("sample", Role::Node)).unwrap();
    let mut visits = vec![];
    for generation in ["first", "next"] {
        let _ = collect::sync(&mut q, true, false, |name, input| {
            Ok(match name {
                "usage.collect" => {
                    visits.push(input["cursor"].clone());
                    let mut out = page("sample", 1, false);
                    out["source_id"] = json!("source-a");
                    out["cursor_version"] = json!(1);
                    out["generation"] = json!(generation);
                    out["records"][0]["metadata_v2"] = json!({"request_id":"fixture"});
                    out
                }
                "pricing.quote" => input,
                "telemetry.ingest" if generation == "first" => {
                    let mut receipt = ack();
                    receipt["data_version"] = json!(2);
                    receipt
                }
                "telemetry.ingest" => ack(),
                _ => panic!(),
            })
        })
        .unwrap();
    }
    assert_eq!(visits, vec![Value::Null, json!("batch-1"), Value::Null]);
    assert_eq!(q.checkpoint().unwrap().unwrap().generation, "first");
    assert_eq!(q.health().unwrap()["staged"], 1);
    assert_eq!(q.count().unwrap(), 1);
}
