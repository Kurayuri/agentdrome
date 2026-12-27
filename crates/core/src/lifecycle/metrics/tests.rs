use super::*;
use crate::{Bundled, Grants, Registry, Store};
use agentdrome_contracts::{Capability, Effect, Fault, Invoke, Manifest};

fn row<'a>(snapshot: &'a Value, runtime: &str, plugin: Option<&str>) -> &'a Value {
    let table = if plugin.is_some() {
        "plugins"
    } else {
        "runtimes"
    };
    snapshot[table]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["runtime"] == runtime && entry["plugin"].as_str() == plugin)
        .unwrap()
}

fn consistent(snapshot: &Value) {
    for table in ["plugins", "runtimes"] {
        for entry in snapshot[table].as_array().unwrap() {
            let failures: u64 = entry["errors"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_u64().unwrap())
                .sum();
            assert_eq!(entry["failed"], failures, "{entry}");
            assert_eq!(
                entry["calls"],
                entry["active"].as_u64().unwrap() + entry["succeeded"].as_u64().unwrap() + failures,
                "{entry}"
            );
        }
    }
}

fn linked() -> Bundled {
    let manifest = Manifest::new("linked", "Linked", "").capability(Capability::new(
        "linked.read",
        "Read",
        Effect::Read,
    ));
    Bundled::builtin(manifest, |call| {
        assert_ne!(call.input["panic"], true, "private-panic");
        Ok(json!({"value":"private-value"}))
    })
    .unwrap()
}

#[test]
fn completed_latency_excludes_active_and_includes_failed_attempts() {
    let mut counts = Counts::default();
    for _ in 0..3 {
        counts.start();
    }
    let view = |counts: &Counts| counts.row(ExecutionKind::Builtin, None);
    assert_eq!(view(&counts)["average_us"], 0);
    counts.finish(30_999, Some(Failure::Busy));
    counts.finish(10_001, None);
    let row = view(&counts);
    assert_eq!(row["average_us"], 20);
    assert_eq!(row["active"], 1);
    assert_eq!(row["last_error"], "busy");
}

#[tokio::test]
async fn dropping_work_and_withdrawing_a_lease_are_distinct() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("state"))?;
    let mut registry = Registry::load(&store, vec![linked()], &Grants::default()).await?;
    let plugin = registry.plugin("linked")?.clone();
    let lease = registry.lease(plugin.id());
    let metrics = Metrics::default();

    let mut pending = Box::pin(metrics.measure(
        &plugin,
        lease.clone(),
        std::future::pending::<Outcome<()>>(),
    ));
    assert!(futures_util::poll!(&mut pending).is_pending());
    let view = metrics.clone().snapshot();
    consistent(&view);
    assert_eq!(row(&view, "builtin", Some("linked"))["active"], 1);
    assert_eq!(row(&view, "builtin", None)["failed"], 0);
    drop(pending);
    let view = metrics.snapshot();
    assert_eq!(row(&view, "builtin", None)["last_error"], "dropped");

    for code in [
        "busy",
        "unavailable",
        "cordis_cancelled",
        "invalid_request",
        "private-code",
    ] {
        let result = metrics
            .measure(&plugin, lease.clone(), async {
                Err::<(), _>(Fault::new(code, "private-message"))
            })
            .await
            .unwrap_err();
        assert_eq!(result.code, code);
    }
    let refusal = Fault::new("forbidden", "private-denial");
    registry.manage(
        &store,
        &Invoke::new("plugin.disable", json!({"id":"linked"})),
        true,
    )?;
    metrics
        .measure(&plugin, lease.clone(), async { Err::<(), _>(refusal) })
        .await
        .unwrap_err();
    assert_eq!(
        row(&metrics.snapshot(), "builtin", None)["last_error"],
        "forbidden"
    );
    metrics
        .measure(&plugin, lease.clone(), async { lease.check() })
        .await
        .unwrap_err();
    assert_eq!(
        row(&metrics.snapshot(), "builtin", None)["last_error"],
        "revoked"
    );
    // A timeout that already won the race stays a timeout, even when the
    // publication becomes visible before the counters are finalized.
    metrics
        .measure(&plugin, lease, async {
            Err::<(), _>(Fault::new("plugin_timeout", "private-time"))
        })
        .await
        .unwrap_err();
    let view = metrics.snapshot();
    consistent(&view);
    assert!(!view.to_string().contains("private"));
    let summary = row(&view, "builtin", Some("linked"));
    assert_eq!(summary["failed"], 9);
    assert_eq!(summary["last_error"], "timeout");
    for category in [
        "busy",
        "waiting",
        "revoked",
        "timeout",
        "dropped",
        "cancelled",
        "forbidden",
        "invalid",
        "internal",
    ] {
        assert_eq!(summary["errors"][category], 1, "{category}: {summary}");
    }
    Ok(())
}

#[test]
fn bounded_detail_keeps_runtime_totals_and_separates_reused_plugin_ids() {
    let metrics = Metrics::default();
    let active = metrics.start("same", ExecutionKind::Builtin);
    metrics.restart("same", ExecutionKind::Cordis);
    for i in 0..MAX_ROWS - 2 {
        metrics.restart(&format!("p{i}"), ExecutionKind::ProcessV1);
    }
    metrics.restart("overflow", ExecutionKind::ProcessV1);
    metrics.restart("same", ExecutionKind::Cordis);
    let dropped = metrics.start("overflow", ExecutionKind::ProcessV1);
    drop(active);
    drop(dropped);
    let snapshot = metrics.snapshot();
    consistent(&snapshot);
    assert_eq!(snapshot["plugins"].as_array().unwrap().len(), MAX_ROWS);
    assert_eq!(snapshot["omitted_calls"], 1);
    assert_eq!(snapshot["omitted_restarts"], 1);
    assert_eq!(row(&snapshot, "builtin", Some("same"))["failed"], 1);
    assert_eq!(row(&snapshot, "cordis", Some("same"))["calls"], 0);
    assert_eq!(row(&snapshot, "cordis", Some("same"))["restarts"], 2);
    assert_eq!(row(&snapshot, "process_v1", None)["restarts"], MAX_ROWS - 1);
    assert_eq!(row(&snapshot, "process_v1", None)["errors"]["dropped"], 1);
    assert!(!snapshot.to_string().contains("overflow"));
}

#[cfg(unix)]
mod backends;
