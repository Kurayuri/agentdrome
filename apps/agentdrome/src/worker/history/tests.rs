use super::*;

const SCHEDULE: Schedule = Schedule {
    usage: true,
    quota: true,
    seconds: 10,
};

#[test]
fn cancelled_jobs_keep_the_last_actual_attempt_across_restarts() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("owner")).unwrap();
    let mut jobs = History::default();
    let start = |jobs: &mut History| {
        jobs.start(&store, "a", Lane::Quota, Trigger::Settings)
            .unwrap()
    };
    let fresh = start(&mut jobs);
    jobs.finish(&store, fresh, Status::Cancelled, None).unwrap();
    assert!(jobs.due("a", Lane::Quota, SCHEDULE, now()));

    let success = start(&mut jobs);
    jobs.finish(&store, success, Status::Ok, None).unwrap();
    let last_success = jobs.completed[0].finished_at;
    let failed = start(&mut jobs);
    jobs.finish(&store, failed, Status::Failed, Some("unavailable"))
        .unwrap();
    // Separate the prior attempt from cancellation without waiting for real time.
    let at = now() - 20;
    let previous = jobs.latest.get_mut("quota:a").unwrap();
    previous.finished_at = Some(at);
    previous.retry_at = Some(at + 15);
    for _ in 0..2 {
        let cancelled = start(&mut jobs);
        jobs.finish(&store, cancelled, Status::Cancelled, None)
            .unwrap();
        jobs = History::load(&store).unwrap();
        let row = jobs.latest.get("quota:a").unwrap();
        assert_eq!(row.last_success, last_success);
        assert_eq!(row.failures, 1);
        assert_eq!(row.retry_at, Some(at + 15));
        assert_eq!(row.next(SCHEDULE), at + 15);
        assert_eq!(
            row.next(Schedule {
                seconds: 60,
                ..SCHEDULE
            }),
            at + 60
        );
    }
}

#[test]
fn interrupted_quota_is_not_reissued_on_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("owner");
    let store = Store::open(&path).unwrap();
    let mut jobs = History::load(&store).unwrap();
    let row = jobs
        .start(&store, "extra", Lane::Quota, Trigger::Source)
        .unwrap();
    assert!(!jobs.due("extra", Lane::Quota, SCHEDULE, i64::MAX));
    assert!(jobs.due("extra", Lane::Usage, SCHEDULE, row.started_at));
    drop(store);
    let store = Store::open(&path).unwrap();
    recover_jobs(&store).unwrap();
    recover_jobs(&store).unwrap();
    let events = store.audit().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].operation, Some(row.operation));
    assert_eq!(events[0].status, "unknown");
    let history = History::load(&store).unwrap();
    assert_eq!(history.completed.len(), 1);
    assert_eq!(history.completed[0].status, Status::Unknown);
    let retry = history.completed[0].retry_at.unwrap();
    assert!(!history.due("extra", Lane::Quota, SCHEDULE, retry - 1));
    assert!(history.due("extra", Lane::Quota, SCHEDULE, retry));
    assert!(!history.due("extra", Lane::Quota, Schedule::default(), i64::MAX));
}

#[test]
fn failures_back_off_independently_and_success_resets_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("owner")).unwrap();
    let mut jobs = History::default();
    for delay in [15, 30, 60, 120, 240, 480, 960, 1920, 3600, 3600] {
        let row = jobs
            .start(&store, "a", Lane::Usage, Trigger::Timer)
            .unwrap();
        jobs.finish(&store, row, Status::Failed, Some("usage_failed"))
            .unwrap();
        let at = jobs.completed[0].finished_at.unwrap();
        assert_eq!(jobs.completed[0].retry_at, Some(at + delay));
        assert!(!jobs.due("a", Lane::Usage, SCHEDULE, at + delay - 1));
        assert!(jobs.due("b", Lane::Usage, SCHEDULE, at));
    }
    let row = jobs
        .start(&store, "a", Lane::Usage, Trigger::Settings)
        .unwrap();
    jobs.finish(&store, row, Status::Ok, None).unwrap();
    let jobs = History::load(&store).unwrap();
    let at = jobs.completed[0].finished_at.unwrap();
    assert_eq!(jobs.completed[0].retry_at, None);
    assert_eq!(jobs.completed[0].failures, 0);
    assert_eq!(jobs.completed[0].last_success, Some(at));
    assert!(!jobs.due("a", Lane::Usage, SCHEDULE, at + 9));
    assert!(jobs.due("a", Lane::Usage, SCHEDULE, at + 10));
    assert!(!jobs.due(
        "a",
        Lane::Usage,
        Schedule {
            seconds: u64::MAX,
            ..SCHEDULE
        },
        at + 10
    ));
}
