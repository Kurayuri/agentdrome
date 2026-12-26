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
