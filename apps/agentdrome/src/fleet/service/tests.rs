use super::*;

fn record() -> Value {
    json!({"id":Uuid::new_v4(),"node_id":"node-1","batch":"pilot-01",
        "action":"switch","from_version":null,"to_version":"0.2.0-rc.1",
        "release_sha256":"a".repeat(64),"status":"applied","stage":"healthy",
        "started_at":1700000000,"finished_at":1700000123})
}

fn service(row: Value) -> Value {
    json!({"mode":"serving","uptime_seconds":40,"history_status":"ok","rollouts":[row]})
}

#[test]
fn current_reports_process_lifetime_even_without_a_journal() {
    let home = tempfile::tempdir().unwrap();
    for (serving, mode) in [(true, "serving"), (false, "one_shot")] {
        let view = current(home.path(), "node-1", serving, 17);
        assert_eq!(
            view,
            json!({"mode":mode,"uptime_seconds":17,"history_status":"ok","rollouts":[]})
        );
        assert_eq!(checked("node-1", &view), Some(view));
    }
}

#[test]
fn peer_and_cache_reports_must_match_the_target_and_complete_public_contract() {
    let raw = service(record());
    assert_eq!(checked("node-1", &raw), Some(raw.clone()));
    assert!(checked("node-2", &raw).is_none());
    for (field, bad) in [
        ("mode", json!("systemd")),
        ("history_status", json!("unavailable")),
        ("uptime_seconds", json!(u64::MAX)),
        ("uptime_seconds", json!(-1)),
        ("rollouts", json!(vec![record(); MAX_RECENT + 1])),
        ("rollouts", json!([raw["rollouts"][0], raw["rollouts"][0]])),
        ("private", json!("hidden")),
    ] {
        let mut altered = raw.clone();
        altered[field] = bad;
        assert!(checked("node-1", &altered).is_none(), "{field}");
    }
    for (field, bad) in [
        ("id", json!(Uuid::nil())),
        ("action", json!("retry")),
        ("node_id", json!("other-node")),
        ("batch", json!("/private/path")),
        ("batch", json!("user\nterminal")),
        ("release_sha256", json!("A".repeat(64))),
        ("release_sha256", json!("f".repeat(63))),
        ("from_version", json!("not-a-version")),
        ("to_version", json!("0.2.0\nprivate")),
        ("status", json!("rolled_back")),
        ("status", json!("running")),
        ("stage", json!("starting")),
        ("started_at", json!(-1)),
        ("finished_at", json!(42)),
        ("finished_at", Value::Null),
        ("error", json!("private")),
    ] {
        let mut row = record();
        row[field] = bad;
        assert!(checked("node-1", &service(row)).is_none(), "{field}");
    }
    let mut running = record();
    running["status"] = json!("running");
    running["finished_at"] = Value::Null;
    assert!(checked("node-1", &service(running.clone())).is_none());
    running["stage"] = json!("starting");
    assert!(checked("node-1", &service(running)).is_some());
    let mut missing = record();
    missing.as_object_mut().unwrap().remove("from_version");
    assert!(checked("node-1", &service(missing)).is_none());
}

#[test]
fn service_history_is_not_implicitly_part_of_generic_public_discovery() {
    let mut snapshot: agentdrome_contracts::Snapshot = serde_json::from_value(json!({
        "node":{"role":"node","id":"node-1","name":"demo","online":true,"last_seen":1},
        "nodes":[],"bindings":[],"plugins":[]
    }))
    .unwrap();
    assert!(snapshot.service.is_none());
    snapshot.service = Some(service(record()));
    snapshot.retain_public();
    assert!(json!(snapshot).get("service").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn newest_first_but_validate_the_whole_file_including_rows_outside_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let save = |rows: &[Value]| {
        agentdrome_core::write_private(
            &dir.path().join("rollouts.json"),
            &serde_json::to_vec(rows).unwrap(),
        )
        .unwrap();
        current(dir.path(), "node-1", true, 999)
    };
    let mut rows: Vec<_> = (0..MAX_STORED).map(|_| record()).collect();
    let expected: Vec<_> = rows.iter().rev().take(MAX_RECENT).collect();
    let valid = save(&rows);
    assert_eq!(valid["rollouts"], json!(expected));
    assert_eq!(checked("node-1", &valid), Some(valid));
    rows.push(record());
    assert_eq!(save(&rows)["history_status"], "unavailable");
    rows.pop();
    rows[0]["command"] = json!("private");
    let invalid = save(&rows);
    assert_eq!(invalid["history_status"], "unavailable");
    assert_eq!(invalid["rollouts"], json!([]));
    assert!(!invalid.to_string().contains("private"));
}

#[cfg(target_os = "linux")]
#[test]
fn ambiguous_or_oversized_file_never_replaces_healthy_service_with_a_raw_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollouts.json");
    let row = record();
    let duplicate = json!([row])
        .to_string()
        .replace("\"batch\":", "\"batch\":\"private\",\"batch\":");
    let positional = json!([[
        row["id"],
        "node-1",
        "pilot",
        "switch",
        null,
        "0.2.0",
        "a".repeat(64),
        "applied",
        "healthy",
        1700000000,
        1700000123
    ]]);
    for bytes in [
        duplicate.into_bytes(),
        positional.to_string().into_bytes(),
        b"not JSON".to_vec(),
        format!("[]{}", " ".repeat(256 * 1024 - 1)).into_bytes(),
    ] {
        agentdrome_core::write_private(&path, &bytes).unwrap();
        assert_eq!(
            current(dir.path(), "node-1", true, 33),
            json!({"mode":"serving","uptime_seconds":33,"history_status":"unavailable","rollouts":[]})
        );
    }
}
