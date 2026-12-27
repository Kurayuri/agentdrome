use super::*;
use agentdrome_plugin_sdk::{Role, Visibility};
use tempfile::TempDir;

fn request(name: &str, input: Value, phase: Phase) -> Call {
    Call {
        local_node: "target".into(),
        node: "target".into(),
        app: demo::APP.into(),
        instance: "default".into(),
        role: Role::Standalone,
        hub_id: None,
        capability: format!("delegation.{name}"),
        input,
        phase,
        preview: None,
    }
}

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn invoke(&self, call: &Call, at: i64) -> Result<Value> {
        run(self.0.path(), call, || at)
    }
    fn read(&self, name: &str, at: i64) -> Value {
        self.invoke(&request(name, json!({}), Phase::Query), at)
            .unwrap()
    }
    fn draft(&self, name: &str, input: Value, at: i64) -> Result<Call> {
        let mut call = request(name, input, Phase::Preview);
        call.preview = Some(self.invoke(&call, at)?);
        call.phase = Phase::Apply;
        Ok(call)
    }
    fn apply(&self, name: &str, input: Value, at: i64) -> Value {
        let draft = self.draft(name, input, at).unwrap();
        self.invoke(&draft, at).unwrap()
    }
    fn issue(&self, revision: u64, at: i64) -> Value {
        self.apply(
            "issue",
            json!({"scope":demo::PROFILE,"ttl_seconds":30,"revision":revision}),
            at,
        )
    }
    fn exercise(&self, revision: u64, at: i64) -> Value {
        self.apply(
            "exercise",
            json!({"scope":demo::PROFILE,"revision":revision}),
            at,
        )
    }
}

#[test]
fn inactive_by_default_and_no_implicit_subject_or_off_host_access() {
    let manifest = manifest::manifest();
    assert!(manifest.requires.is_empty() && manifest.permissions.is_empty());
    assert!(
        manifest
            .capabilities
            .iter()
            .all(|c| c.visibility == Visibility::Local)
    );
    assert_eq!(manifest.apps, [demo::APP]);
    let f = Fixture::new();
    assert_eq!(f.read("status", 100)["state"], "absent");
    assert_eq!(f.read("audit", 100)["entries"], json!([]));
    for input in [
        json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":0}),
        json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":901}),
        json!({"revision":0,"scope":"*","ttl_seconds":60}),
        json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":60,"audience":"another"}),
        json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":60,"subject":"some-login"}),
    ] {
        assert!(f.draft("issue", input, 100).is_err());
    }
    let input = json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":60});
    let mut call = f.draft("issue", input, 100).unwrap();
    call.preview = None;
    assert!(f.invoke(&call, 100).is_err());
    assert_eq!(f.read("status", 100)["state"], "absent");
    let issued = f.issue(0, 100);
    assert_eq!(issued["grant"]["audience"], "target");
    let mut status = request("status", json!({}), Phase::Query);
    status.node = "other".into();
    assert!(f.invoke(&status, 101).is_err());
    status.local_node = "other".into();
    assert!(f.invoke(&status, 101).is_err());
    status.local_node.clear();
    assert!(f.invoke(&status, 101).is_err());
}

#[test]
fn preview_does_not_persist_and_cannot_cross_expiration_or_replay() {
    let f = Fixture::new();
    let issue = f
        .draft(
            "issue",
            json!({"revision":0,"scope":demo::PROFILE,"ttl_seconds":30}),
            100,
        )
        .unwrap();
    assert!(!f.0.path().join("demo.sqlite3").exists());
    let active = f.invoke(&issue, 109).unwrap();
    assert_eq!(active["grant"]["expires_at"], 139);
    assert!(f.invoke(&issue, 109).is_err());
    assert_eq!(f.read("status", 108)["state"], "clock_rollback");
    let call = f
        .draft("exercise", json!({"revision":1,"scope":demo::PROFILE}), 138)
        .unwrap();
    assert_eq!(call.preview.as_ref().unwrap()["decision"], "active");
    assert!(f.invoke(&call, 139).is_err());
    assert_eq!(f.read("status", 139)["revision"], 1);
    let denial = f.exercise(1, 139);
    assert_eq!(denial["allowed"], false);
    assert_eq!(denial["decision"], "expired");
    assert!(denial["sample"].is_null());
    assert_eq!(f.exercise(2, 120)["decision"], "clock_rollback");
    let renewed = f.issue(3, 140);
    assert_ne!(renewed["grant"]["reference"], active["grant"]["reference"]);
    assert!(f.invoke(&call, 141).is_err());
    let allowed = f.exercise(4, 141);
    assert_eq!(allowed["allowed"], true);
    assert_eq!(allowed["sample"]["name"], "演练用户");
}

#[test]
fn offline_stop_sticks_until_explicit_revocation_is_confirmed() {
    let f = Fixture::new();
    f.issue(0, 100);
    f.apply("simulate", json!({"revision":1,"event":"disconnect"}), 101);
    assert_eq!(f.exercise(2, 101)["decision"], "unverified");
    let stopped = f.apply("revoke", json!({"revision":3}), 101);
    assert_eq!(stopped["revocation"], "unconfirmed");
    assert_eq!(f.exercise(4, 101)["decision"], "revoked");
    f.apply("simulate", json!({"revision":5,"event":"reconnect"}), 102);
    assert_eq!(f.exercise(6, 102)["decision"], "revoked");
    assert!(
        f.draft(
            "issue",
            json!({"revision":7,"scope":demo::USAGE,"ttl_seconds":30}),
            103
        )
        .is_err()
    );
    assert_eq!(
        f.apply("revoke", json!({"revision":7}), 103)["revocation"],
        "confirmed"
    );
    f.issue(8, 104);
    assert_eq!(f.read("status", 104)["state"], "active");
}

#[test]
fn scope_and_independent_provider_revocation_checked_on_each_use() {
    let f = Fixture::new();
    f.issue(0, 100);
    let denial = f.apply("exercise", json!({"revision":1,"scope":demo::USAGE}), 100);
    assert_eq!(denial["decision"], "wrong_scope");
    assert_eq!(denial["allowed"], false);
    assert!(denial["sample"].is_null());
    let draft = f
        .draft("exercise", json!({"revision":2,"scope":demo::PROFILE}), 101)
        .unwrap();
    f.apply("simulate", json!({"revision":2,"event":"disconnect"}), 101);
    f.apply(
        "simulate",
        json!({"revision":3,"event":"provider_revoke"}),
        102,
    );
    assert_eq!(f.read("status", 102)["state"], "unverified");
    let reconnected = f.apply("simulate", json!({"revision":4,"event":"reconnect"}), 102);
    assert_eq!(reconnected["state"], "revoked");
    assert!(f.invoke(&draft, 103).is_err());
    assert_eq!(f.exercise(5, 103)["decision"], "revoked");
    let audit = f.read("audit", 104);
    assert_eq!(audit["entries"].as_array().unwrap().len(), 6);
    assert_eq!(audit["entries"][0]["decision"], "revoked");
    assert_eq!(audit["entries"][4]["decision"], "wrong_scope");
    assert!(!audit.to_string().contains("演练用户"));
}

#[test]
fn concurrent_confirmations_commit_once_and_preserve_the_audit_pair() {
    let fixture = Fixture::new();
    let call = fixture
        .draft(
            "issue",
            json!({"revision":0,"scope":demo::USAGE,"ttl_seconds":60}),
            100,
        )
        .unwrap();
    let outcomes = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| fixture.invoke(&call, 100)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
    let status = fixture.read("status", 101);
    assert_eq!(status["revision"], 1);
    let audit = fixture.read("audit", 101);
    assert_eq!(audit["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        audit["entries"][0]["reference"],
        status["grant"]["reference"]
    );
    assert_eq!(
        fixture.apply("exercise", json!({"scope":demo::USAGE,"revision":1}), 102)["sample"]["requests"],
        3
    );
}

#[test]
fn failed_audit_rolls_back_and_retention_is_bounded() {
    let f = Fixture::new();
    let state = f.issue(0, 100);
    let db = store::open(f.0.path(), true).unwrap();
    db.execute_batch(
        "CREATE TRIGGER abort_audit BEFORE INSERT ON audit BEGIN
        SELECT RAISE(ABORT, 'synthetic audit failure'); END;",
    )
    .unwrap();
    let revoke = f.draft("revoke", json!({"revision":1}), 101).unwrap();
    assert!(f.invoke(&revoke, 101).is_err());
    assert_eq!(f.read("status", 101), state);
    assert_eq!(f.read("audit", 101)["entries"].as_array().unwrap().len(), 1);
    db.execute_batch("DROP TRIGGER abort_audit").unwrap();
    f.apply("revoke", json!({"revision":1}), 101);
    for revision in 2..102 {
        assert_eq!(f.exercise(revision, 102)["decision"], "revoked");
    }
    let audit = f.read("audit", 102);
    assert_eq!(audit["entries"].as_array().unwrap().len(), 100);
    assert_eq!(audit["entries"][0]["revision"], 102);
    assert_eq!(audit["entries"][99]["revision"], 3);
}
