use super::*;

fn fixture() -> (Target, Value) {
    let target = Target {
        pool: "workspace".to_owned(),
        revision: "revision".to_owned(),
    };
    let row = json!({"node":"local","app":"codex","at":700,"provider":"native","id":"old-id",
        "status":"ok","metrics":[{"percent":0}],
        "target_v2":{"id":"native:current","pool_ref":target.pool,"revision":target.revision}});
    (target, row)
}

#[test]
fn partial_pages_require_progress_and_a_single_snapshot() {
    let (target, row) = fixture();
    let mut latest = Latest::default();
    let page = json!({"snapshot":"s1","observations":[row],"has_more":true});
    assert!(latest.more(&page, "local", &target, 1000).unwrap());
    assert_eq!(latest.offset, 1);
    for bad in [
        json!({"snapshot":"s2","observations":[],"has_more":false}),
        json!({"snapshot":"s1","observations":[],"has_more":true}),
        json!({"observations":[],"has_more":false}),
    ] {
        assert!(latest.more(&bad, "local", &target, 1000).is_err());
    }
    let last = json!({"snapshot":"s1","observations":[row],"has_more":false});
    assert!(!latest.more(&last, "local", &target, 1000).unwrap());
}

#[test]
fn only_the_current_default_login_can_supply_evidence() {
    let (target, row) = fixture();
    let mut latest = Latest::default();
    let mut other = row.clone();
    other["at"] = json!(800);
    other["target_v2"]["id"] = json!("account:another");
    assert!(latest.visit(&other, "local", &target, 1000).unwrap());
    assert!(latest.sample.is_none());
    // The freshness interval is inclusive, with no future timestamps.
    for now in [699, 1001] {
        assert!(
            Latest::default()
                .visit(&row, "local", &target, now)
                .is_err()
        );
    }
    assert!(latest.visit(&row, "local", &target, 1000).unwrap());
    assert_eq!(latest.sample.unwrap().at, 700);
}

#[test]
fn a_timestamp_without_a_valid_observation_id_is_not_ordering_evidence() {
    let id = "quota:00000000700000000001:ffffffff-ffff-4fff-8fff-ffffffffffff";
    assert_eq!(nanos(id, 700), Some(700_000_000_001));
    assert_eq!(nanos(id, 701), None);
    assert_eq!(nanos(&id.replace("-8fff-", "-0fff-"), 700), None);
    assert_eq!(nanos(&id.replace("-4fff-", "-5fff-"), 700), None);
    assert_eq!(nanos(&id.replace("quota:0", "quota:"), 700), None);
}
