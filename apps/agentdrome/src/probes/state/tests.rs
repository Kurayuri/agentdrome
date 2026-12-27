use super::Kind::{Kicker, Lmfpd};
use super::*;

fn plan(kind: Kind) -> Plan {
    Plan {
        config: Arm {
            kind,
            model: "test-a".into(),
            every: 60,
            max_runs: 2,
            cost_microusd: 100,
            daily_microusd: 300,
        },
        native: serde_json::from_value(json!({
            "fingerprint":kind == Lmfpd, "codex_sha256":"a", "lmfpd_sha256":null,
            "environment_sha256":"b"
        }))
        .unwrap(),
        revision: "r1".into(),
        pool: "p1".into(),
    }
}

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(&home.path().join("state")).unwrap();
    (home, store)
}

#[test]
fn in_flight_survives_history_pressure_and_disarms_both_plans_on_crash() {
    let (_home, store) = store();
    let mut state = State::default();
    assert_eq!(state.view(DAY)["automatic"], false);
    for kind in Kind::ALL {
        state.update(&store, kind, Some(plan(kind)), DAY).unwrap();
    }
    assert!(state.due(Kicker, DAY));
    state
        .observe(
            "p1",
            vec![Window {
                key: "codex.primary".into(),
                reset_at: DAY * 2,
            }],
            DAY,
        )
        .unwrap();
    let id = state.reserve(&store, Kicker, DAY).unwrap();
    assert_eq!(state.blocked(Lmfpd, DAY + 120), Some("in_progress"));
    assert!(!state.due(Kicker, DAY + 120));
    for _ in 0..72 {
        state.update(&store, Lmfpd, Some(plan(Lmfpd)), DAY).unwrap();
    }
    assert_eq!(state.history.len(), 64);
    State::recover(&store).unwrap();
    State::recover(&store).unwrap();
    let mut state = State::load(&store).unwrap();
    assert_eq!(state.view(DAY)["automatic"], false);
    let recovered = state.history.iter().find(|entry| entry.id == id).unwrap();
    assert_eq!(recovered.status, "unknown");
    assert_eq!(recovered.reason, "interrupted");
    assert_eq!(state.epoch(Kicker), 2);
    assert_eq!(state.epoch(Lmfpd), 74);
    assert_eq!(state.windows("p1")[0].reset_at, DAY * 2);
    assert!(state.windows("other").is_empty());
    assert!(state.finish(&store, &id, "ok", "").is_err());
    let mut expensive = plan(Kicker);
    expensive.config.cost_microusd = 250;
    state
        .update(&store, Kicker, Some(expensive), DAY + 60)
        .unwrap();
    assert_eq!(state.blocked(Kicker, DAY + 60), Some("budget_exhausted"));
    assert_eq!(state.view(DAY)["jobs"][0]["reserved_microusd"], 100);
}

#[test]
fn charges_failures_and_preserves_the_interval_across_utc_rollover() {
    let (_home, store) = store();
    let mut state = State::default();
    let first = 2 * DAY - 120;
    state
        .update(&store, Lmfpd, Some(plan(Lmfpd)), first)
        .unwrap();
    for at in [first, first + 70] {
        let id = state.reserve(&store, Lmfpd, at).unwrap();
        state.finish(&store, &id, "unknown", "interrupted").unwrap();
        state = State::load(&store).unwrap();
        assert_eq!(state.blocked(Lmfpd, at - 1), Some("clock_changed"));
        assert_eq!(state.blocked(Lmfpd, at + 1), Some("too_soon"));
    }
    assert_eq!(state.view(2 * DAY - 1)["jobs"][1]["runs_today"], 2);
    assert_eq!(state.view(2 * DAY)["jobs"][1]["reserved_microusd"], 0);
    assert_eq!(state.blocked(Lmfpd, 2 * DAY), Some("too_soon"));
    assert_eq!(state.blocked(Lmfpd, 2 * DAY + 10), None);
    state.reserve(&store, Lmfpd, 2 * DAY + 10).unwrap();
    assert_eq!(
        state.view(2 * DAY + 10)["jobs"][1]["reserved_microusd"],
        100
    );
}

#[test]
fn disabling_or_revising_a_schedule_does_not_reset_the_day_count() {
    let (_home, store) = store();
    let mut state = State::default();
    let mut next = plan(Kicker);
    next.config.max_runs = 1;
    state
        .update(&store, Kicker, Some(next.clone()), DAY)
        .unwrap();
    let id = state.reserve(&store, Kicker, DAY).unwrap();
    state.update(&store, Kicker, None, DAY + 5).unwrap();
    state.finish(&store, &id, "ok", "").unwrap();
    assert!(!state.due(Kicker, DAY + 60));
    next.config.model = "new-model".into();
    state.update(&store, Kicker, Some(next), DAY + 15).unwrap();
    assert_eq!(state.blocked(Kicker, DAY + 60), Some("daily_limit"));
    assert!(state.reserve(&store, Kicker, DAY + 65).is_err());
    let state = State::load(&store).unwrap();
    assert_eq!(state.epoch(Kicker), 3);
    assert_eq!(state.view(DAY)["jobs"][0]["runs_today"], 1);
}

#[test]
fn regrant_and_restart_never_revive_remote_spending_or_erase_usage() {
    let (_home, store) = store();
    let mut grant = json!({"revision":7,"destination":"node:fingerprint","scopes":["probes.arm"]});
    let authority = "management.delegation.v1";
    store.set(authority, &grant).unwrap();
    let mut state = State::default();
    let lease = serde_json::from_value(json!({"revision":1,"grant":grant})).unwrap();
    state
        .update_managed(&store, Kicker, Some(plan(Kicker)), DAY, Some(lease))
        .unwrap();
    state.update(&store, Lmfpd, Some(plan(Lmfpd)), DAY).unwrap();
    let receipt = state.reserve(&store, Kicker, DAY).unwrap();
    state.finish(&store, &receipt, "ok", "").unwrap();
    assert!(State::load(&store).unwrap().due(Kicker, DAY + 120));
    grant["revision"] = json!(8);
    grant["scopes"] = json!([]);
    store.set(authority, &grant).unwrap();
    assert!(!State::load(&store).unwrap().due(Kicker, DAY + 120));
    grant["revision"] = json!(9);
    grant["scopes"] = json!(["probes.arm"]);
    store.set(authority, &grant).unwrap();
    State::recover(&store).unwrap();
    let mut current = State::load(&store).unwrap();
    assert!(!current.due(Kicker, DAY + 120));
    assert!(current.due(Lmfpd, DAY + 120));
    assert_eq!(current.view(DAY)["jobs"][0]["reserved_microusd"], 100);
    // A new, independent local approval is not a continuation of the lease.
    current
        .update(&store, Kicker, Some(plan(Kicker)), DAY + 120)
        .unwrap();
    grant["revision"] = json!(10);
    store.set(authority, &grant).unwrap();
    let state = State::load(&store).unwrap();
    assert!(state.due(Kicker, DAY + 120));
    assert_eq!(state.view(DAY)["jobs"][0]["runs_today"], 1);
}
