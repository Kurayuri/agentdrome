use super::*;

fn disputed(dir: &std::path::Path) -> (Call, Queue) {
    let mut c = target("sample", Role::Node);
    let mut q = Queue::open(dir, &c).unwrap();
    q.comparison = Comparison::Available;
    let response = collect::sync(&mut q, true, false, |op, input| {
        Ok(match op {
            "usage.collect" => {
                let mut candidate = page("sample", 1, false);
                candidate["records"][0]["revision"] = json!(2);
                candidate
            }
            "pricing.quote" => input,
            "telemetry.compare" => json!({"unchanged":0, "replayed":[]}),
            "telemetry.ingest" => json!({"inserted":0,"duplicates":0,"updated":0,
                "conflicts":1,"conflict_indices":[0]}),
            _ => panic!("unexpected call {op}"),
        })
    })
    .unwrap();
    assert_eq!(response["usage"]["quarantined"], 1);
    assert_eq!(response["pending"], 0);
    c.phase = Phase::Preview;
    (c, q)
}

fn replay(higher: u64) -> Value {
    json!({"snapshot":"current","native_matches":1,"higher_revisions":higher,
        "unchanged":1,"replayed":[0],"new":0,"conflicts":0})
}

fn duplicate() -> Value {
    json!({"inserted":0,"duplicates":1,"conflicts":0,"updated":0})
}

#[test]
fn dismissing_an_older_draft_requires_stable_proof_and_an_exact_replay() {
    let dir = tempdir().unwrap();
    let (mut c, mut q) = disputed(dir.path());
    q.comparison = Comparison::Unavailable;
    assert!(q.retry(1, &c, &mut |_, _| panic!()).is_err());
    q.comparison = Comparison::Available;
    let preview = q
        .retry(1, &c, &mut |op, _| {
            assert_eq!(op, "telemetry.compare");
            Ok(replay(1))
        })
        .unwrap();
    assert_eq!(preview["superseded"], true);
    c.preview = Some(preview);
    c.phase = Phase::Apply;
    let mut changed = replay(1);
    changed["snapshot"] = json!("later");
    let mut inconsistent = replay(1);
    inconsistent["replayed"] = json!([]);
    for review in [replay(0), changed, inconsistent, json!({})] {
        assert!(
            q.retry(1, &c, &mut |op, _| {
                assert_eq!(op, "telemetry.compare");
                Ok(review.clone())
            })
            .is_err()
        );
    }
    let mut retired = duplicate();
    retired["retired"] = json!(1);
    for reply in [ack(), retired] {
        assert!(
            q.retry(1, &c, &mut |op, _| Ok(match op {
                "telemetry.compare" => replay(1),
                "telemetry.ingest" => reply.clone(),
                _ => panic!(),
            }))
            .is_err()
        );
    }
    assert_eq!(q.health().unwrap()["quarantined"], 1);
    let result = q
        .retry(1, &c, &mut |op, _| {
            Ok(match op {
                "telemetry.compare" => replay(1),
                "telemetry.ingest" => duplicate(),
                _ => panic!(),
            })
        })
        .unwrap();
    assert_eq!(result["superseded"], true);
    assert_eq!(result["queued"], false);
    assert_eq!(q.health().unwrap()["quarantined"], 0);
    assert_eq!(q.count().unwrap(), 0);
}

#[test]
fn lost_local_receipt_still_delivers_the_original_even_after_local_retention() {
    for retired in [false, true] {
        let dir = tempdir().unwrap();
        let (mut c, mut q) = disputed(dir.path());
        c.preview = Some(q.retry(1, &c, &mut |_, _| Ok(replay(0))).unwrap());
        c.phase = Phase::Apply;
        let mut accepted = Value::Null;
        assert!(
            q.retry(1, &c, &mut |op, batch| match op {
                "telemetry.compare" => Ok(replay(0)),
                "telemetry.ingest" => {
                    accepted = batch;
                    anyhow::bail!("committed but reply lost")
                }
                _ => panic!(),
            })
            .is_err()
        );
        assert_eq!(accepted["records"][0]["revision"], 2);
        drop(q);
        let mut q = Queue::open(dir.path(), &c).unwrap();
        q.comparison = Comparison::Available;
        assert_eq!(q.health().unwrap()["quarantined"], 1);
        let result = q
            .retry(1, &c, &mut |op, batch| {
                assert_eq!(batch, accepted);
                Ok(match op {
                    "telemetry.compare" => replay(0),
                    "telemetry.ingest" => {
                        let mut ack = duplicate();
                        if retired {
                            ack["retired"] = json!(1);
                        }
                        ack
                    }
                    _ => panic!(),
                })
            })
            .unwrap();
        assert_eq!(result["status"], "ok");
        assert_eq!(q.health().unwrap()["quarantined"], 0);
        assert_eq!(q.pending("usage").unwrap()["batch"], accepted);
    }
}
