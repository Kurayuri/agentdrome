use super::*;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
};

fn prepare(ctx: &mut Context, op: &str, name: &str) -> Call {
    let mut call = request(op, json!({"name":name}), Phase::Preview);
    call.preview = Some(handle(ctx, &call).unwrap());
    call.phase = Phase::Apply;
    call
}

fn apply(ctx: &mut Context, op: &str, name: &str) -> Value {
    let call = prepare(ctx, op, name);
    handle(ctx, &call).unwrap()
}

fn entries(ctx: &mut Context) -> Vec<Value> {
    read(ctx, "export", json!({}))["rows"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn backup_preserves_hidden_rows_raw_ids_gateway_and_same_second_observations() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let mut ctx = Context::for_test(root);
    let mut second = quota();
    second["id"] = json!("quota:2");
    second["target_v2"] = json!({"id":"window","revision":"5","account_ref":"a"});
    second["metrics"][0]["percent"] = json!(0.12345678901234567_f64);
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("b",11)],
        "observations":[quota(),second]}),
    )
    .unwrap();
    let old = "codex_session:thread-v1:s:usage:resp_original";
    {
        let db = Connection::open(root.join("ledger.db")).unwrap();
        let mut day = sample("day", 0);
        day["end"] = json!(100);
        day["requests"] = json!(3);
        day["cost_kind"] = json!("recorded");
        day["cost_usd"] = json!("1.020304050607080901");
        let mut gateway = sample("gateway:request", 14);
        gateway["source"] = json!("gateway");
        for (node, rank, usage) in [
            ("real", 3, day),
            ("real", 0, sample(old, 12)),
            ("paired", 0, gateway),
        ] {
            let row = ledger::Entry {
                node: node.into(),
                rank,
                native_history: false,
                metric: ledger::Metric::Usage(serde_json::from_value(usage).unwrap()),
            };
            row.validate().unwrap();
            row.write(&db).unwrap();
        }
        ledger::bump(&db).unwrap();
    }
    let original = entries(&mut ctx);
    assert_eq!(original.len(), 6);
    assert_eq!(
        read(&mut ctx, "history", json!({}))["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let pending = prepare(&mut ctx, "backup", "day_1");
    assert!(!root.join("backups").exists());
    let report = handle(&mut ctx, &pending).unwrap();
    assert_eq!(report["verified"], true);
    assert_eq!(
        report["counts"],
        json!({"nodes":2,"details":2,"days":1,"gateway":1,
        "observations":2,"recorded":1,"estimated":3,"unknown":0,"v2":1})
    );
    assert!(!report.to_string().contains(old));
    let path = root.join("backups/day_1.jsonl");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(handle(&mut ctx, &pending).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::rename(root.join("ledger.db"), root.join("prior")).unwrap();
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("a",101),sample("z",108)]}),
    )
    .unwrap();
    let report = apply(&mut ctx, "recover", "day_1");
    assert_eq!(report["inserted"], 6);
    assert_eq!(report["conflicts"], 0);
    let result = entries(&mut ctx);
    assert_eq!(result.len(), 8);
    for row in original {
        assert!(result.contains(&row));
    }
    let snapshot = read(&mut ctx, "export", json!({}))["snapshot"].clone();
    let repeated = apply(&mut ctx, "recover", "day_1");
    assert_eq!(repeated["duplicates"], 6);
    assert_eq!(repeated["inserted"], 0);
    assert_eq!(read(&mut ctx, "export", json!({}))["snapshot"], snapshot);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn reject_amount_or_quota_disagreement_even_when_other_rows_are_missing() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path());
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("a",3),sample("b",4)],"observations":[quota()]}),
    )
    .unwrap();
    apply(&mut ctx, "backup", "before");
    fs::rename(dir.path().join("ledger.db"), dir.path().join("prior")).unwrap();
    let mut changed = sample("b", 4);
    changed["cost_usd"] = json!("0.05");
    let mut newer = quota();
    newer["metrics"][0]["percent"] = json!(22.1);
    write(
        &mut ctx,
        "ingest",
        json!({"records":[changed],"observations":[newer]}),
    )
    .unwrap();
    let original = entries(&mut ctx);
    let call = prepare(&mut ctx, "recover", "before");
    let plan = call.preview.as_ref().unwrap();
    assert_eq!(plan["safe"], false);
    assert_eq!(plan["conflicts"], 2);
    assert_eq!(plan["inserted"], 1);
    assert!(handle(&mut ctx, &call).is_err());
    assert_eq!(entries(&mut ctx), original);
}

#[test]
fn changed_generation_corrupt_file_and_failed_readback_abort_the_whole_recovery() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let mut ctx = Context::for_test(root);
    let stale = prepare(&mut ctx, "backup", "stale");
    write(&mut ctx, "ingest", json!({"records":[sample("b",3)]})).unwrap();
    assert!(handle(&mut ctx, &stale).is_err());
    assert!(!root.join("backups/stale.jsonl").exists());
    apply(&mut ctx, "backup", "valid");
    fs::rename(root.join("ledger.db"), root.join("prior")).unwrap();
    let stale = prepare(&mut ctx, "recover", "valid");
    assert!(!root.join("ledger.db").exists());
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("retained",4)]}),
    )
    .unwrap();
    let before = entries(&mut ctx);
    assert!(handle(&mut ctx, &stale).is_err());
    let recover = prepare(&mut ctx, "recover", "valid");
    let path = root.join("backups/valid.jsonl");
    let content = fs::read_to_string(&path).unwrap();
    for broken in [
        content.replace("\"input\":80", "\"input\":90"),
        format!("{content}extra\n"),
        content.trim_end().to_owned(),
        "x".repeat(3 * 1024 * 1024 + 1),
    ] {
        fs::write(&path, broken).unwrap();
        assert!(handle(&mut ctx, &recover).is_err());
        assert_eq!(entries(&mut ctx), before);
    }
    fs::write(&path, content).unwrap();
    let db = Connection::open(root.join("ledger.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER damage AFTER INSERT ON entries BEGIN
        DELETE FROM entries WHERE id='retained'; END;",
    )
    .unwrap();
    let error = handle(&mut ctx, &recover).unwrap_err();
    assert!(error.to_string().contains("readback"));
    assert_eq!(entries(&mut ctx), before);
    db.execute_batch("DROP TRIGGER damage").unwrap();
    assert_eq!(handle(&mut ctx, &recover).unwrap()["inserted"], 1);
    assert_eq!(entries(&mut ctx).len(), 2);
    db.execute_batch("CREATE TABLE removal_markers(id TEXT PRIMARY KEY)")
        .unwrap();
    for (op, name) in [("backup", "future"), ("recover", "valid")] {
        assert!(handle(&mut ctx, &request(op, json!({"name":name}), Phase::Preview)).is_err());
    }
}

#[test]
fn listing_is_local_metadata_only_and_does_not_follow_paths_or_links() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let mut ctx = Context::for_test(root);
    let folder = root.join("backups");
    let outside = tempdir().unwrap();
    for name in [
        "",
        "..",
        "../exit",
        "/tmp/file",
        "name.jsonl",
        "with space",
        &"a".repeat(65),
    ] {
        assert!(
            handle(
                &mut ctx,
                &request("backup", json!({"name":name}), Phase::Preview)
            )
            .is_err()
        );
    }
    assert_eq!(read(&mut ctx, "backups", json!({}))["items"], json!([]));
    assert!(!folder.exists());
    symlink(outside.path(), &folder).unwrap();
    for (op, phase) in [
        ("backup", Phase::Preview),
        ("recover", Phase::Preview),
        ("backups", Phase::Query),
    ] {
        let input = if op == "backups" {
            json!({})
        } else {
            json!({"name":"outside"})
        };
        assert!(handle(&mut ctx, &request(op, input, phase)).is_err());
    }
    assert_eq!(outside.path().read_dir().unwrap().count(), 0);
    fs::remove_file(&folder).unwrap();
    apply(&mut ctx, "backup", "good");
    let file = folder.join("good.jsonl");
    let private = Permissions::from_mode(0o600);
    for name in [
        "not.safe.jsonl",
        "notes",
        "unverified.jsonl",
        "hard.jsonl",
        "shared.jsonl",
    ] {
        let path = folder.join(name);
        fs::write(&path, "not a ledger").unwrap();
        fs::set_permissions(path, private.clone()).unwrap();
    }
    fs::set_permissions(folder.join("shared.jsonl"), Permissions::from_mode(0o644)).unwrap();
    fs::hard_link(folder.join("hard.jsonl"), folder.join("other.jsonl")).unwrap();
    fs::create_dir(folder.join("subdir.jsonl")).unwrap();
    symlink(&file, folder.join("link.jsonl")).unwrap();
    for name in ["shared", "hard", "other", "link", "subdir", "unverified"] {
        assert!(
            handle(
                &mut ctx,
                &request("recover", json!({"name":name}), Phase::Preview)
            )
            .is_err()
        );
    }
    let a = read(&mut ctx, "backups", json!({"limit":1}));
    let b = read(&mut ctx, "backups", json!({"limit":1,"offset":1}));
    assert_eq!(a["has_more"], true);
    assert_eq!(b["has_more"], false);
    let mut names = [
        a["items"][0]["name"].as_str().unwrap(),
        b["items"][0]["name"].as_str().unwrap(),
    ];
    names.sort_unstable();
    assert_eq!(names, ["good", "unverified"]);
    assert_eq!(a["items"][0].as_object().unwrap().len(), 3);
    assert!(!root.join("ledger.db").exists());
    for (op, phase) in [
        ("backup", Phase::Preview),
        ("recover", Phase::Preview),
        ("backups", Phase::Query),
    ] {
        let input = if op == "backups" {
            json!({})
        } else {
            json!({"name":"good"})
        };
        let mut remote = request(op, input, phase);
        remote.node = "remote".into();
        assert!(handle(&mut ctx, &remote).is_err());
    }
}
