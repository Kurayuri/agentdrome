use super::*;

#[test]
fn pages_resume_and_verify_destination() {
    let dir = tempfile::tempdir().unwrap();
    let rows = vec![json!({"v":1}), json!({"v":2}), json!({"v":3})];
    let first = export(1, &rows, &json!({"limit":1})).unwrap();
    let last = export(1, &rows, &json!({"cursor":first["next"]})).unwrap();
    let empty = snapshot(1, &[]).unwrap();
    let stamp = snapshot(1, &rows).unwrap();
    let ack = restore(dir.path(), 1, &empty, &first, |_| unreachable!()).unwrap();
    assert_eq!(ack["complete"], false);
    assert_eq!(
        restore(dir.path(), 1, &empty, &first, |_| unreachable!()).unwrap(),
        ack
    );
    let changed = snapshot(1, &[json!(99)]).unwrap();
    assert!(restore(dir.path(), 1, &changed, &last, |_| unreachable!()).is_err());
    assert!(restore(dir.path(), 1, &empty, &last, |_| Ok(empty.clone())).is_err());
    let ack = restore(dir.path(), 1, &empty, &last, |v| {
        assert_eq!(v, rows);
        snapshot(1, v)
    })
    .unwrap();
    assert_eq!(ack["received"], 3);
    assert_eq!(
        restore(dir.path(), 1, &stamp, &last, |_| unreachable!()).unwrap(),
        ack
    );
}

#[test]
fn refuses_missing_tampered_and_mixed_snapshot_pages() {
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<_> = (1..=3).map(|v| json!({"row":v})).collect();
    let first = export(2, &rows, &json!({"limit":1})).unwrap();
    let mut changed = rows.clone();
    changed[1] = json!("same count, different data");
    assert!(export(2, &changed, &json!({"cursor":first["next"]})).is_err());
    let second = export(2, &rows, &json!({"cursor":first["next"],"limit":1})).unwrap();
    let last = export(2, &rows, &json!({"cursor":second["next"]})).unwrap();
    let before = snapshot(2, &[]).unwrap();
    let stage = |value: &Value| restore(dir.path(), 2, &before, value, |_| unreachable!());
    assert!(stage(&last).is_err());
    stage(&first).unwrap();
    assert!(stage(&last).is_err());
    for (field, new) in [
        ("schema", json!(1)),
        ("snapshot", json!("wrong")),
        ("offset", json!(2)),
        ("previous", json!("bad")),
        ("digest", json!("bad")),
        ("next", Value::Null),
        ("rows", json!([{"different":1}])),
        ("total", json!(5)),
    ] {
        let mut altered = second.clone();
        altered[field] = new;
        assert!(stage(&altered).is_err());
    }
    stage(&second).unwrap();
    stage(&second).unwrap();
    let journal = dir.path().join("pages.jsonl");
    fs::write(&journal, b"truncated").unwrap();
    assert!(stage(&last).is_err());
    // Restart from scratch, even after a damaged interrupted journal.
    stage(&first).unwrap();
    stage(&second).unwrap();
    restore(dir.path(), 2, &before, &last, |r| snapshot(2, r)).unwrap();
    assert!(!journal.exists());
}

#[test]
fn exact_hash_allows_empty_and_stable_page_size_independent_transfers() {
    let dir = tempfile::tempdir().unwrap();
    let old = [json!({"a":1,"b":[true,0.5]})];
    let before = snapshot(1, &old).unwrap();
    assert_eq!(
        before,
        snapshot(1, &[json!({"b":[true,0.5],"a":1})]).unwrap()
    );
    assert_ne!(before, snapshot(2, &old).unwrap());
    let page = export(1, &[], &json!({})).unwrap();
    let ack = restore(dir.path(), 1, &before, &page, |r| {
        assert!(r.is_empty());
        snapshot(1, r)
    })
    .unwrap();
    assert_eq!(ack["received"], 0);
    assert_eq!(ack["complete"], true);
    let large = json!("x".repeat(MAX_PAGE));
    assert!(export(1, &[large], &json!({})).is_err());
    for n in [0, 101] {
        assert!(export(1, &old, &json!({"limit":n})).is_err());
    }
}

#[test]
fn bytes_appended_before_a_crash_are_not_accepted_as_committed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let rows = vec![json!(0), json!(1), json!(2)];
    let before = snapshot(1, &[]).unwrap();
    let mut cursor = Value::Null;
    for n in 0..3 {
        let page = export(1, &rows, &json!({"cursor":cursor,"limit":1})).unwrap();
        restore(dir.path(), 1, &before, &page, |published| {
            assert_eq!(published, rows);
            snapshot(1, published)
        })
        .unwrap();
        cursor = page["next"].clone();
        if n == 0 {
            let mut journal = OpenOptions::new()
                .append(true)
                .open(dir.path().join("pages.jsonl"))
                .unwrap();
            journal.write_all(b"partial uncommitted line").unwrap();
        }
    }
    assert_eq!(cursor, Value::Null);
}
