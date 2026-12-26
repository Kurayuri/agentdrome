use super::*;
use agentdrome_plugin_sdk::Role;
use rusqlite::Connection;
use serde_json::json;
use std::sync::{Arc, Barrier};
use tempfile::TempDir;
use uuid::Uuid;

fn call(app: &str, capability: &str, phase: Phase, input: Value) -> Call {
    Call {
        app: app.into(),
        capability: capability.into(),
        input,
        phase,
        instance: "default".into(),
        node: "desk".into(),
        local_node: "desk".into(),
        role: Role::Standalone,
        hub_id: None,
        preview: None,
    }
}

fn configure(db: &Connection, app: &str, revision: u64, budget: u32) -> Result<Value> {
    let (cap, input) = if budget == 0 {
        (
            "caller.revoke",
            json!({"caller":"worker","revision":revision}),
        )
    } else {
        (
            "caller.save",
            json!({"caller":"worker","revision":revision,
          "providers":[{"id":"p","revision":7}],"models":["demo"],"concurrency":1,
          "daily_budget":budget}),
        )
    };
    let mut c = call(app, cap, Phase::Preview, input);
    let provider = |_: &str| {
        assert_ne!(budget, 0, "revocation cannot require the provider to exist");
        Ok(
            json!({"id":"p","app":app,"revision":7,"assigned":false,"custody":"local",
            "protocol":if app=="codex" {"responses"} else {"gemini"}}),
        )
    };
    let preview = policy::change(db, &c, provider)?;
    c.phase = Phase::Apply;
    assert!(policy::change(db, &c, provider).is_err());
    c.preview = Some(preview.clone());
    assert_eq!(policy::change(db, &c, provider)?, preview);
    Ok(preview)
}

fn request(boot: Uuid, revision: u64) -> Value {
    json!({"caller":"worker","revision":revision,"provider_id":"p","provider_revision":7,
        "model":"demo","policy":"ordered","attempt":Uuid::new_v4(),"boot":boot})
}

fn reserve(db: &Connection, app: &str, r: &Value, at: i64) -> Value {
    admission::reserve(db, app, serde_json::from_value(r.clone()).unwrap(), at).unwrap()
}

fn finish(db: &Connection, app: &str, r: &Value, outcome: &str) -> bool {
    let v = json!({"attempt":r["attempt"],"boot":r["boot"],"outcome":outcome});
    admission::finish(db, app, serde_json::from_value(v).unwrap()).unwrap()["finished"] == true
}

fn audit(db: &Connection, app: &str) -> Value {
    admission::audit(
        db,
        app,
        serde_json::from_value(json!({"caller":"worker","limit":5})).unwrap(),
    )
    .unwrap()["entries"]
        .clone()
}

fn usage(db: &Connection, app: &str, at: i64) -> Value {
    policy::list(db, app, at).unwrap()["callers"][0].clone()
}

fn check(db: &Connection, app: &str, r: Option<u64>) -> Value {
    let mut v = json!({"caller":"worker"});
    if let Some(revision) = r {
        v["revision"] = json!(revision);
    }
    admission::check(db, app, serde_json::from_value(v).unwrap()).unwrap()
}

#[test]
fn pinned_provider_exact_model_and_policy_are_rechecked_at_admission() -> Result<()> {
    let temp = TempDir::new()?;
    let db = store::open(temp.path(), true)?;
    let boot = Uuid::new_v4();
    assert_eq!(check(&db, "codex", None)["reason"], "missing");
    let plan = configure(&db, "codex", 0, 5)?;
    assert!(plan["before"].is_null());
    assert_eq!(plan["after"]["revision"], 1);
    assert!(configure(&db, "codex", 0, 20).is_err());
    assert_eq!(check(&db, "agy", None)["reason"], "missing");
    assert_eq!(
        check(&db, "codex", None),
        json!({"caller":"worker","allowed":true,"app":"codex",
        "revision":1,"providers":[{"id":"p","revision":7}],"models":["demo"]})
    );
    for (field, value, reason) in [
        ("provider_id", json!("other"), "provider"),
        ("provider_revision", json!(8), "provider"),
        ("model", json!("Demo"), "model"),
    ] {
        let mut r = request(boot, 1);
        r[field] = value;
        assert_eq!(reserve(&db, "codex", &r, 1)["reason"], reason);
    }
    assert_eq!(usage(&db, "codex", 1)["used"], 0);
    let r = request(boot, 1);
    assert_eq!(reserve(&db, "codex", &r, 1)["allowed"], true);
    configure(&db, "codex", 1, 3)?;
    assert_eq!(check(&db, "codex", Some(1))["reason"], "stale");
    assert_eq!(
        reserve(&db, "codex", &request(boot, 1), 1)["reason"],
        "stale"
    );
    assert_eq!(
        reserve(&db, "codex", &request(boot, 2), 1)["reason"],
        "concurrency"
    );
    configure(&db, "codex", 2, 0)?;
    assert_eq!(check(&db, "codex", None)["reason"], "revoked");
    assert_eq!(
        reserve(&db, "codex", &request(boot, 2), 1)["reason"],
        "revoked"
    );
    assert!(finish(&db, "codex", &r, "success"));
    configure(&db, "codex", 3, 1)?;
    assert_eq!(
        reserve(&db, "codex", &request(boot, 4), 1)["reason"],
        "budget"
    );
    assert_eq!(usage(&db, "codex", 1)["used"], 1);
    Ok(())
}

#[test]
fn in_flight_requests_survive_midnight_and_all_terminal_outcomes_consume_budget() -> Result<()> {
    let temp = TempDir::new()?;
    let db = store::open(temp.path(), true)?;
    configure(&db, "codex", 0, 4)?;
    let boot = Uuid::new_v4();
    let r = request(boot, 1);
    assert_eq!(reserve(&db, "codex", &r, 86399)["reason"], "reserved");
    assert_eq!(reserve(&db, "codex", &r, 86399)["reason"], "duplicate");
    assert_eq!(usage(&db, "codex", 86400)["used"], 0);
    assert_eq!(
        reserve(&db, "codex", &request(boot, 1), 86400)["reason"],
        "concurrency"
    );
    assert!(!finish(&db, "agy", &r, "success"));
    let mut altered = r.clone();
    altered["boot"] = json!(Uuid::new_v4());
    assert!(!finish(&db, "codex", &altered, "success"));
    assert!(finish(&db, "codex", &r, "success"));
    assert!(finish(&db, "codex", &r, "success"));
    assert!(!finish(&db, "codex", &r, "unknown"));
    for outcome in ["rejected", "failed", "unknown", "cancelled"] {
        let next = request(boot, 1);
        assert_eq!(reserve(&db, "codex", &next, 86400)["allowed"], true);
        assert!(finish(&db, "codex", &next, outcome));
    }
    assert_eq!(
        reserve(&db, "codex", &request(boot, 1), 86400)["reason"],
        "budget"
    );
    assert_eq!(
        reserve(&db, "codex", &request(boot, 1), 86399)["reason"],
        "clock"
    );
    assert_eq!(usage(&db, "codex", 86399)["clock_skew"], true);
    assert_eq!(usage(&db, "codex", 86400)["used"], 4);
    assert_eq!(usage(&db, "codex", 86400)["active"], 0);
    assert_eq!(usage(&db, "codex", 172800)["remaining"], 4);
    Ok(())
}

#[test]
fn restart_reclaims_abandoned_slots_across_apps_without_refunding_or_reviving_old_boots()
-> Result<()> {
    let temp = TempDir::new()?;
    let boot = Uuid::new_v4();
    let old = request(boot, 1);
    {
        let db = store::open(temp.path(), true)?;
        for app in ["codex", "agy"] {
            configure(&db, app, 0, 4)?;
        }
        assert_eq!(reserve(&db, "agy", &old, 1)["allowed"], true);
        assert_eq!(reserve(&db, "codex", &request(boot, 1), 1)["allowed"], true);
        assert_eq!(usage(&db, "agy", 1)["active"], 1);
    }
    let db = store::open(temp.path(), true)?;
    let new = Uuid::new_v4();
    let second = request(new, 1);
    assert_eq!(reserve(&db, "codex", &second, 1)["allowed"], true);
    assert_eq!(usage(&db, "codex", 1)["used"], 2);
    assert_eq!(audit(&db, "agy")[0]["outcome"], "unknown");
    assert_eq!(usage(&db, "agy", 1)["active"], 0);
    assert_eq!(usage(&db, "agy", 1)["used"], 1);
    assert!(!finish(&db, "agy", &old, "success"));
    assert_eq!(reserve(&db, "agy", &request(boot, 1), 1)["reason"], "stale");
    assert_eq!(usage(&db, "codex", 1)["active"], 1);
    assert_eq!(
        reserve(&db, "agy", &request(new, 1), 1)["reason"],
        "reserved"
    );
    assert!(finish(&db, "codex", &second, "success"));
    Ok(())
}

#[test]
fn host_calls_are_atomic_and_filter_untrusted_fields() -> Result<()> {
    let temp = TempDir::new()?;
    let db = store::open(temp.path(), true)?;
    configure(&db, "codex", 0, 1)?;
    let r = request(Uuid::new_v4(), 1);
    let mut ctx = Context::for_test(temp.path());
    let mut c = call("codex", "caller.reserve", Phase::Apply, r.clone());
    c.node = "other".into();
    assert!(handle(&mut ctx, &c).is_err());
    c.node = "desk".into();
    c.input["body"] = json!("ignored");
    assert!(handle(&mut ctx, &c).is_err());
    c.input = r;
    db.execute_batch(
        "CREATE TRIGGER unavailable BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'failed'); END",
    )?;
    assert!(handle(&mut ctx, &c).is_err());
    assert_eq!(usage(&db, "codex", now())["used"], 0);
    assert_eq!(audit(&db, "codex"), json!([]));
    db.execute_batch("DROP TRIGGER unavailable")?;
    assert_eq!(handle(&mut ctx, &c)?["allowed"], true);
    assert_eq!(handle(&mut ctx, &c)?["reason"], "duplicate");
    assert_eq!(usage(&db, "codex", now())["used"], 1);
    Ok(())
}

#[test]
fn simultaneous_attempts_do_not_overbook_the_last_slot() -> Result<()> {
    let temp = TempDir::new()?;
    let db = store::open(temp.path(), true)?;
    configure(&db, "codex", 0, 8)?;
    let barrier = Arc::new(Barrier::new(6));
    let boot = Uuid::new_v4();
    let tasks: Vec<_> = (0..6)
        .map(|_| {
            let barrier = barrier.clone();
            let dir = temp.path().to_owned();
            std::thread::spawn(move || {
                let mut ctx = Context::for_test(dir);
                let c = call("codex", "caller.reserve", Phase::Apply, request(boot, 1));
                barrier.wait();
                handle(&mut ctx, &c).unwrap()
            })
        })
        .collect();
    let replies: Vec<_> = tasks.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(replies.iter().filter(|v| v["allowed"] == true).count(), 1);
    assert_eq!(
        replies
            .iter()
            .filter(|v| v["reason"] == "concurrency")
            .count(),
        5
    );
    assert_eq!(usage(&db, "codex", now())["used"], 1);
    Ok(())
}

#[test]
fn trimming_the_audit_preserves_pending_capacity_and_prevents_replay() -> Result<()> {
    let temp = TempDir::new()?;
    let mut db = store::open(temp.path(), true)?;
    let tx = db.transaction()?;
    configure(&tx, "codex", 0, 500)?;
    let boot = Uuid::new_v4();
    let first = request(boot, 1);
    let live = request(boot, 1);
    assert_eq!(reserve(&tx, "codex", &first, 1)["allowed"], true);
    assert!(finish(&tx, "codex", &first, "unknown"));
    assert_eq!(reserve(&tx, "codex", &live, 1)["allowed"], true);
    for _ in 0..260 {
        assert_eq!(
            reserve(&tx, "codex", &request(boot, 1), 2)["reason"],
            "concurrency"
        );
    }
    assert_eq!(
        tx.query_row("SELECT count(*) FROM audit", [], |r| r.get::<_, u32>(0))?,
        257
    );
    assert_eq!(audit(&tx, "codex").as_array().unwrap().len(), 5);
    assert_eq!(reserve(&tx, "codex", &first, 3)["reason"], "duplicate");
    assert!(finish(&tx, "codex", &first, "unknown"));
    assert!(finish(&tx, "codex", &live, "success"));
    assert_eq!(usage(&tx, "codex", 3)["used"], 2);
    assert_eq!(usage(&tx, "codex", 3)["active"], 0);
    Ok(())
}
