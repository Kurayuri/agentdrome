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

#[test]
fn ordinary_rows_keep_the_original_snapshot_and_need_no_copy() {
    let rows = vec![
        json!(1),
        json!({"object":"原始"}),
        json!("a".repeat(MAX_PAGE - 2)),
    ];
    let framed = fragment(rows.clone()).unwrap();
    assert_eq!(rows, framed);
    assert_eq!(snapshot(1, &rows).unwrap(), snapshot(1, &framed).unwrap());
    assert!(matches!(
        reassemble(&framed).unwrap(),
        std::borrow::Cow::Borrowed(_)
    ));
    assert!(fragment(vec![json!({"_agentdrome_fragment_v1":0})]).is_err());
}

#[test]
fn fragmented_records_span_pages_but_keep_the_original_order_and_payload() {
    let dir = tempfile::tempdir().unwrap();
    let rows = vec![
        json!("first"),
        json!({"data":"\"\\🍀".repeat(MAX_PAGE / 8 + 1)}),
        json!({"data":"a".repeat(MAX_PAGE)}),
        json!("last"),
    ];
    let framed = fragment(rows.clone()).unwrap();
    let mut cursor = Value::Null;
    let empty = snapshot(1, &[]).unwrap();
    let mut pages = 0;
    loop {
        let page = export(1, &framed, &json!({"cursor":cursor})).unwrap();
        let ack = restore(dir.path(), 1, &empty, &page, |published| {
            let result = reassemble(published)?;
            assert_eq!(result.as_ref(), rows);
            snapshot(1, &fragment(result.into_owned())?)
        })
        .unwrap();
        pages += 1;
        if ack["complete"] == true {
            break;
        }
        cursor = page["next"].clone();
    }
    assert!(pages > 2);
}

#[test]
fn malformed_or_excessive_fragments_fail_before_publication() {
    let mut rows = fragment(vec![json!("a".repeat(MAX_PAGE))]).unwrap();
    assert!(reassemble(&rows[1..]).is_err());
    assert!(reassemble(&rows[..rows.len() - 1]).is_err());
    rows.swap(0, 1);
    assert!(reassemble(&rows).is_err());
    rows.swap(0, 1);
    for (key, mut change) in [
        ("bytes", json!(u64::MAX)),
        ("bytes", json!(1)),
        ("_agentdrome_fragment_v1", json!(1)),
        ("digest", json!("b".repeat(64))),
        ("data", json!("broken")),
        (
            "data",
            json!("A".repeat(rows[0]["data"].as_str().unwrap().len())),
        ),
    ] {
        std::mem::swap(&mut rows[0][key], &mut change);
        assert!(reassemble(&rows).is_err());
        std::mem::swap(&mut rows[0][key], &mut change);
    }
    let too_many = vec![json!({"_agentdrome_fragment_v1":0}); 513];
    assert!(
        reassemble(&too_many)
            .unwrap_err()
            .to_string()
            .contains("too many")
    );
}
