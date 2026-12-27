use super::*;
use agentdrome_metrics::TargetRef;

fn failure() -> Value {
    let target = TargetRef::current_native("node", "demo", "native:demo", Some("plus"));
    json!({"id":"q:failed","app":"demo","provider":"native","at":1520,
        "target_v2":target,"status":"rate_limited","metrics":[]})
}

#[test]
fn periodic_failures_must_describe_the_local_current_target() {
    let dir = tempdir().unwrap();
    let mut queue = Queue::open(dir.path(), &target("demo", Role::Node)).unwrap();
    for (key, invalid) in [
        ("target_v2", Value::Null),
        ("provider", json!("other")),
        ("status", json!("unrecognized")),
        ("metrics", json!([{"key":"old","label":"old","percent":0}])),
        (
            "target_v2",
            json!(TargetRef::current_native(
                "other",
                "demo",
                "native:demo",
                Some("plus")
            )),
        ),
        (
            "target_v2",
            json!(TargetRef {
                account_ref: Some("managed".into()),
                ..TargetRef::current_native("node", "demo", "native:demo", Some("plus"))
            }),
        ),
    ] {
        let mut bad = failure();
        bad[key] = invalid;
        let result = collect::sync(&mut queue, false, true, |method, _| {
            assert_eq!(method, "quota.collect");
            Ok(bad.clone())
        })
        .unwrap();
        assert_eq!(result["status"], "failed");
        assert_eq!(result["pending"], 0);
        assert!(queue.state("quota").unwrap().1.is_none());
    }
}

#[test]
fn receipt_retry_preserves_a_failed_query_and_does_not_advance_last_success() {
    let dir = tempdir().unwrap();
    let mut call = target("demo", Role::Node);
    call.input = json!({"diagnostics":true});
    let mut queue = Queue::open(dir.path(), &call).unwrap();
    let first = collect::sync(&mut queue, false, true, |method, _| {
        Ok(match method {
            "quota.collect" => failure(),
            "telemetry.ingest" => ack(), // old receiver did not acknowledge target_v2
            _ => panic!(),
        })
    })
    .unwrap();
    assert_eq!(first["quota"]["error"], "quota_ingest_failed");
    assert!(queue.state("quota").unwrap().1.is_some());
    assert_eq!(queue.count().unwrap(), 0);
    drop(queue);
    let mut queue = Queue::open(dir.path(), &call).unwrap();
    let result = collect::sync(&mut queue, false, true, |method, input| {
        assert_eq!(method, "telemetry.ingest");
        assert_eq!(input["observations"][0]["id"], "q:failed");
        let mut receipt = ack();
        receipt["data_version"] = json!(2);
        Ok(receipt)
    })
    .unwrap();
    assert_eq!(result["status"], "failed");
    assert_eq!(result["quota"]["observations"], 1);
    assert_eq!(result["quota"]["error"], "quota_unavailable");
    assert_eq!(queue.count().unwrap(), 1);
    let pending = queue.pending("quota").unwrap();
    assert_eq!(pending["data_version"], 2);
    assert_eq!(pending["batch"]["observations"][0], failure());
    let report = queue.report(dir.path(), &call).unwrap();
    let detail = &report["diagnostics"]["items"][0];
    assert_eq!(detail["last_error"], "quota_unavailable");
    assert_eq!(detail["last_success"], Value::Null);
    assert_eq!(detail["staged"], false);
}
