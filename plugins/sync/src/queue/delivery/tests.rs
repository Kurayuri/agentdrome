use super::*;
use tempfile::tempdir;

fn query(role: Role) -> Call {
    Call {
        capability: "telemetry.health".to_string(),
        node: "n".into(),
        local_node: "n".into(),
        app: "codex".into(),
        instance: "default".into(),
        input: json!({"diagnostics":true}),
        phase: Phase::Query,
        role,
        hub_id: Some("private-current-hub".into()),
        preview: None,
    }
}

fn report(dir: &Path, call: &Call) -> Value {
    Queue::open(dir, call).unwrap().report(dir, call).unwrap()
}

fn initialize(dir: &Path, call: &Call) -> Connection {
    Queue::open(
        dir,
        &Call {
            phase: Phase::Apply,
            ..call.clone()
        },
    )
    .unwrap()
    .db
}

#[test]
fn old_queues_are_not_assigned_or_migrated_by_diagnostics() {
    let directory = tempdir().unwrap();
    let dir = directory.path();
    let mut call = query(Role::Node);
    let path = dir.join("delivery.db");
    assert_eq!(report(dir, &call)["diagnostics"]["items"], json!([]));
    assert!(!path.exists());
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE lanes(node,app,lane,cursor,staged,last_success,last_error,checked);
        CREATE TABLE outbox(id INTEGER PRIMARY KEY,node,app,lane,body);
        INSERT INTO outbox VALUES(1,'n','codex','usage','{\"records\":[{\"at\":40},{\"at\":5}]}');",
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    let result = report(dir, &call);
    let row = &result["diagnostics"]["items"][0];
    assert_eq!(row["pending"], 1);
    assert_eq!(row["paused"], 1);
    assert_eq!(row["unbound"], 1);
    assert_eq!(row["first_pending_at"], 5);
    call.input = json!({});
    assert!(report(dir, &call).get("diagnostics").is_none());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn exact_lanes_exclude_stale_failures_and_never_disclose_originals() {
    let directory = tempdir().unwrap();
    let dir = directory.path();
    let call = query(Role::Node);
    let db = initialize(dir, &call);
    db.execute_batch("
        INSERT INTO lanes VALUES('n','codex','usage','private-cursor',
          '{\"count\":2,\"batch\":{\"records\":[{\"at\":123},{\"at\":23}]}}',1,'usage_ingest_conflict',5);
        INSERT INTO lanes VALUES('n','agy','usage',NULL,NULL,2,NULL,6);
        INSERT INTO lanes VALUES('private-node','codex','usage',NULL,NULL,2,NULL,6);
        INSERT INTO outbox VALUES(1,'n','codex','usage','{\"records\":[{\"id\":\"private-event\",\"at\":45}]}','private-current-hub');
        INSERT INTO outbox VALUES(2,'n','codex','usage','{\"records\":[{\"at\":3}]}','private-past-hub');
        INSERT INTO outbox VALUES(3,'n','codex','quota','{\"observations\":[{\"at\":6}]}','private-past-hub');
        INSERT INTO outbox VALUES(4,'private-node','codex','usage','{}','private-current-hub');
        INSERT INTO delivery_issues VALUES('n','codex','usage',1,'upgrade_hub',678);
        INSERT INTO delivery_issues VALUES('n','codex','quota',3,'hub_conflict',679);
        INSERT INTO quarantine VALUES(1,'n','codex','usage',100,'private-before','private-after',0,
           'private-source','private-hub','private-content','private-digest');").unwrap();
    let lane = format!("quota:{}", "a".repeat(64));
    db.execute("INSERT INTO lanes VALUES('n','codex',?1,NULL,'{\"count\":1,\"batch\":{\"observations\":[{\"at\":12}]}}',NULL,NULL,NULL)",
        [&lane]).unwrap();
    db.execute(
        "INSERT INTO quota_backoff VALUES('n','codex',?1,1,unixepoch()+3600)",
        [&lane],
    )
    .unwrap();
    drop(db);
    let path = dir.join("delivery.db");
    let before = std::fs::read(&path).unwrap();
    let result = report(dir, &call);
    assert!(!result.to_string().contains("private-"));
    assert_eq!(result["pending"], 3);
    let rows = result["diagnostics"]["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let usage = &rows[0];
    assert_eq!(usage["pending"], 2);
    assert_eq!(usage["paused"], 1);
    assert_eq!(usage["first_pending_at"], 3);
    assert_eq!(usage["first_staged_at"], 23);
    assert_eq!(usage["staged_records"], 2);
    assert_eq!(usage["staged_replay"], false);
    assert_eq!(usage["quarantined"], 1);
    assert_eq!(usage["delivery_error"], "upgrade_hub");
    assert!(rows[1].get("delivery_error").is_none());
    assert_eq!(rows[1]["first_pending_at"], 6);
    assert_eq!(rows[2]["lane"], lane);
    assert_eq!(rows[2]["staged_replay"], true);
    assert_eq!(rows[2]["first_staged_at"], 12);
    assert!(rows[2]["retry_at"].is_number());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn hub_inbox_is_app_scoped_paginated_and_can_precede_v2_markers() {
    let directory = tempdir().unwrap();
    let dir = directory.path();
    let mut call = query(Role::Hub);
    initialize(dir, &call)
        .execute_batch("INSERT INTO lanes VALUES('n','codex','usage',NULL,NULL,2,NULL,2);")
        .unwrap();
    let db = Connection::open(dir.join("gateway.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE inbox(seq INTEGER PRIMARY KEY,node,app,measurement,conflicts);
         INSERT INTO inbox VALUES(1,'a','codex','{\"at\":44}',0),(2,'a','codex','{\"at\":7}',3),
           (3,'b','codex','{\"at\":8}',0),(4,'c','agy','{\"at\":10}',0);",
    )
    .unwrap();
    call.input = json!({"diagnostics":true,"limit":2});
    let result = report(dir, &call);
    let page = &result["diagnostics"];
    assert_eq!(page["next_offset"], 2);
    let gateway = &page["items"][1];
    assert_eq!(gateway["node"], "a");
    assert_eq!(gateway["pending"], 2);
    assert_eq!(gateway["disputed"], 1);
    assert_eq!(gateway["incompatible"], 0);
    assert_eq!(gateway["first_pending_at"], 7);
    db.execute_batch(
        "CREATE TABLE blocked_v2(seq INTEGER PRIMARY KEY); INSERT INTO blocked_v2 VALUES(3);",
    )
    .unwrap();
    call.input["offset"] = json!(2);
    let result = report(dir, &call);
    let page = &result["diagnostics"];
    assert_eq!(page["has_more"], false);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["node"], "b");
    assert_eq!(page["items"][0]["incompatible"], 1);
    call.role = Role::Standalone;
    assert_eq!(report(dir, &call)["diagnostics"]["items"], json!([]));
    assert_eq!(report(dir, &call)["gateway_pending"], 0);
    assert_eq!(
        crate::queue::destinations(dir, &call).unwrap()["targets"],
        json!([])
    );
    db.execute(
        "INSERT INTO inbox VALUES(5,'n','codex','{\"at\":12}',0)",
        [],
    )
    .unwrap();
    call.input["offset"] = json!(0);
    let result = report(dir, &call);
    assert_eq!(result["gateway_pending_by_node"], json!({"n":1}));
    assert_eq!(result["diagnostics"]["items"][1]["node"], "n");
    assert_eq!(result["diagnostics"]["has_more"], false);
    assert_eq!(
        crate::queue::destinations(dir, &call).unwrap()["targets"],
        json!([{"kind":"local_gateway","app":"codex","lane":"usage"}])
    );
}
