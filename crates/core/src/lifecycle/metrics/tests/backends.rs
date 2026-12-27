use super::*;
use crate::{Core, Origin};

#[tokio::test]
async fn diagnostics_do_not_execute_plugins_or_disclose_faults() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("state"))?;
    let node = store.identity(None, Some("private-node"))?;
    let exe = dir.path().join("reader");
    crate::process::fixture::executable(
        &exe,
        r#"#!/bin/sh
set -eu
read -r request
echo invoked >> "$AGENTDROME_HOME/seen"
echo '{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"private-response"}}'
"#,
    )?;
    let reader = Bundled::fixture(
        exe,
        Manifest::new("reader", "Reader", "").capability(Capability::new(
            "reader.read",
            "Read",
            Effect::Read,
        )),
    );
    let seen = store.home().join("seen");
    let host = Core::open(store, node, vec![reader, linked()], Grants::default()).await?;
    let before = host.diagnose().await?;
    assert_eq!(before["metrics"]["plugins"], json!([]));
    assert!(!seen.exists());
    let request = |cap, panic| {
        Invoke::new(cap, json!({"secret":"private-key", "panic":panic})).app("private-app")
    };
    host.invoke(request("linked.read", false), Origin::Local)
        .await?;
    for (cap, expected) in [
        ("reader.read", "plugin_error"),
        ("linked.read", "plugin_unavailable"),
    ] {
        let error = host
            .invoke(request(cap, true), Origin::Local)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, expected);
    }
    let snapshot = host.runtime_metrics();
    consistent(&snapshot);
    assert_eq!(row(&snapshot, "builtin", None)["succeeded"], 1);
    assert_eq!(
        row(&snapshot, "builtin", Some("linked"))["errors"]["unavailable"],
        1
    );
    assert_eq!(
        row(&snapshot, "process_v1", Some("reader"))["errors"]["plugin_error"],
        1
    );
    assert_eq!(row(&snapshot, "process_v1", None)["calls"], 1);
    assert!(!snapshot.to_string().contains("private"));
    assert_eq!(host.diagnose().await?["metrics"], snapshot);
    assert_eq!(host.runtime_metrics(), snapshot);
    assert_eq!(std::fs::read_to_string(seen)?, "invoked\n");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn cordis_bad_reply_and_real_nested_calls_are_charged_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let host = crate::registry::tests::scripts::host(dir.path()).await?;
    assert_eq!(host.diagnose().await?["metrics"]["plugins"], json!([]));
    let req = Invoke::new("brief.show", json!({"bad":true})).app("demo");
    let failure = host.invoke(req, Origin::Local).await.err().unwrap();
    assert_eq!(failure.code, "plugin_protocol");
    let req = Invoke::new("report.read", json!({})).app("demo");
    host.invoke(req, Origin::Local).await?;
    let snapshot = host.runtime_metrics();
    consistent(&snapshot);
    let brief = row(&snapshot, "cordis", Some("brief"));
    assert_eq!(brief["calls"], 2);
    assert_eq!(brief["succeeded"], 1);
    assert_eq!(brief["last_error"], "protocol");
    assert_eq!(brief["errors"]["protocol"], 1);
    assert_eq!(row(&snapshot, "process_v1", None)["calls"], 2);
    for id in ["metric", "report"] {
        assert_eq!(row(&snapshot, "process_v1", Some(id))["succeeded"], 1);
    }
    assert_eq!(host.diagnose().await?["metrics"], snapshot);
    Ok(())
}

#[tokio::test]
async fn live_diagnostics_distinguish_client_drop_from_authorization_withdrawal()
-> anyhow::Result<()> {
    use tokio::time::{Duration, sleep, timeout};

    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("state"))?;
    let node = store.identity(None, Some("fixture"))?;
    let exe = dir.path().join("blocking");
    crate::process::fixture::executable(
        &exe,
        r#"#!/bin/sh
set -eu
read -r request
echo started >> "$AGENTDROME_HOME/seen"
read -r release
"#,
    )?;
    let reader = Bundled::fixture(
        exe,
        Manifest::new("blocking", "Blocking", "").capability(Capability::new(
            "blocking.read",
            "Read",
            Effect::Read,
        )),
    );
    let seen = store.home().join("seen");
    let host = Core::open(store, node, vec![reader], Grants::default()).await?;
    let spawn = || {
        let host = host.clone();
        tokio::spawn(async move {
            host.invoke(Invoke::new("blocking.read", json!({})), Origin::Local)
                .await
        })
    };
    let cancelled = spawn();
    let revoked = spawn();
    timeout(Duration::from_secs(3), async {
        while std::fs::read_to_string(&seen)
            .unwrap_or_default()
            .lines()
            .count()
            != 2
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let active = host.diagnose().await?;
    consistent(&active["metrics"]);
    assert_eq!(
        row(&active["metrics"], "process_v1", Some("blocking"))["active"],
        2
    );

    cancelled.abort();
    assert!(cancelled.await.err().unwrap().is_cancelled());
    let remaining = host.runtime_metrics();
    assert_eq!(row(&remaining, "process_v1", None)["active"], 1);
    let disable = Invoke::new("plugin.disable", json!({"id":"blocking"}));
    let preview = host
        .invoke(disable, Origin::Cli)
        .await?
        .operation_id
        .unwrap();
    host.confirm(&preview, Origin::Cli).await?;
    let failure = timeout(Duration::from_secs(2), revoked)
        .await??
        .err()
        .unwrap();
    assert_eq!(failure.code, "forbidden");
    let snapshot = host.runtime_metrics();
    consistent(&snapshot);
    let entry = row(&snapshot, "process_v1", Some("blocking"));
    assert_eq!(entry["calls"], 2);
    assert_eq!(entry["active"], 0);
    assert_eq!(entry["errors"]["revoked"], 1);
    assert_eq!(entry["errors"]["dropped"], 1);
    assert_eq!(entry["last_error"], "revoked");
    assert_eq!(std::fs::read_to_string(seen)?.lines().count(), 2);
    Ok(())
}
