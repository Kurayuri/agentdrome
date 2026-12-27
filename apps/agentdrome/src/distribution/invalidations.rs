//! Exercise the actual v1 queue and ledger with an offline, synthetic source.
//! Use the build inventory only when explicitly requested by the test runner.
use super::{grants, ledger_changed};
use agentdrome_contracts::{Call, Capability, Effect, Invoke, Manifest, Phase, Role};
use agentdrome_core::{Bundled, Core, Origin, ServiceEvent, ServiceEvents, Store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

const SUMMARY: &str = "telemetry.summary";

#[test]
fn ledger_rules_exclude_no_ops_and_queue_commands() {
    let policy = grants(false);
    assert!(policy.invalidation_target(SUMMARY));
    for read in ["telemetry.pending", "telemetry.health", "telemetry.history"] {
        assert!(!policy.invalidation_target(read));
    }
    let mut call = Call {
        local_node: "fixture".into(),
        node: "fixture".into(),
        hub_id: None,
        capability: "telemetry.ingest".into(),
        app: "sample".into(),
        instance: "default".into(),
        input: json!({}),
        phase: Phase::Apply,
        preview: None,
        role: Role::Standalone,
    };
    assert!(!ledger_changed(
        &call,
        &json!({"inserted":0,"updated":0,"duplicates":1})
    ));
    assert!(ledger_changed(&call, &json!({"inserted":0,"updated":1})));
    assert!(!ledger_changed(&call, &json!({"inserted":"invalid"})));
    call.capability = "telemetry.reprice".into();
    assert!(!ledger_changed(&call, &json!({"repriced":0})));
    call.capability = "telemetry.import".into();
    call.input = json!({"dry_run":true});
    assert!(!ledger_changed(&call, &json!({"inserted":1})));
    call.input = json!({});
    assert!(!ledger_changed(
        &call,
        &json!({"inserted":1,"dry_run":true})
    ));
    assert!(ledger_changed(
        &call,
        &json!({"inserted":1,"dry_run":false})
    ));
    call.capability = "telemetry.restore".into();
    assert!(!ledger_changed(&call, &json!({"complete":false})));
    assert!(ledger_changed(&call, &json!({"complete":true})));
    for cap in ["telemetry.maintain", "telemetry.recover"] {
        call.capability = cap.into();
        assert!(!ledger_changed(&call, &json!({"verified":false})));
        assert!(ledger_changed(&call, &json!({"verified":true})));
    }
    call.capability = "telemetry.ack".into();
    assert!(!ledger_changed(&call, &json!({"acknowledged":true})));
}

fn requests(id: u64) -> Value {
    json!([{"id":format!("session:{id}"),"at":id,"app":"sample","model":"fixture",
         "provider":"offline","input":73,"output":19,"source":"session"}])
}

fn programs() -> Result<Vec<Bundled>> {
    let dir =
        PathBuf::from(env::var_os("AGENTDROME_TEST_PROGRAMS").context("build inventory required")?);
    let table: Value =
        serde_json::from_slice(&fs::read(dir.join("agentdrome-distribution.json"))?)?;
    let entries = table["plugins"].as_array().context("missing inventory")?;
    let mut plugins = vec![];
    for id in ["telemetry", "sync", "pricing"] {
        let row = entries
            .iter()
            .find(|item| item["id"] == id)
            .context("missing program")?;
        ensure!(row["manifest"]["id"] == id, "unexpected plugin identity");
        plugins.push(Bundled::process_v1(
            dir.join(format!("agentdrome-{id}")),
            row["sha256"].as_str().context("missing digest")?.into(),
            serde_json::from_value(row["manifest"].clone())?,
        )?);
    }
    let source = Manifest::new("fixture", "Offline", "").capability(Capability::new(
        "usage.collect",
        "Sample",
        Effect::Read,
    ));
    plugins.push(Bundled::builtin(source, |_| {
        Ok(json!({
            "records":requests(1),"cursor":"sample-1","has_more":false
        }))
    })?);
    Ok(plugins)
}

fn req(name: &str, input: Value) -> Invoke {
    Invoke::new(name, input).app("sample")
}

async fn reader(core: &Core, tmp: &Path) -> Result<()> {
    let manifest = Manifest::new("brief", "Brief", "")
        .requires(SUMMARY)
        .capability(Capability::new("brief.show", "Report", Effect::Read).inject(SUMMARY));
    let frame = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    let path = tmp.join("brief");
    fs::write(
        &path,
        format!(
            r#"#!/bin/sh
set -eu
read -r frame
case "$frame" in
    *'"method":"manifest"'*) echo '{frame}'; exit;;
esac
echo '{{"jsonrpc":"2.0","id":2,"method":"host.call","params":{{"capability":"telemetry.summary","input":{{}}}}}}'
read -r reply
printf '{{"jsonrpc":"2.0","id":1,"result":%s}}\n' "$reply"
"#
        ),
    )?;
    core.install(&path, &[]).await?;
    let enable = Invoke::new("plugin.enable", json!({"id":"brief"}));
    let ticket = core
        .invoke(enable, Origin::Cli)
        .await?
        .operation_id
        .unwrap();
    core.confirm(&ticket, Origin::Cli).await?;
    Ok(())
}

async fn subscribe(core: &Arc<Core>) -> Result<ServiceEvents> {
    let request = req("brief.show", json!({}));
    let report = core
        .explain_resolution(json!({
            "app":"sample","instance":"default","version":1,"capability":"brief.show"
        }))
        .await?;
    let generation = report["state"]["generation"]
        .as_u64()
        .context("no reader activation")?;
    Ok(core
        .watch_service(&request, "brief", generation, SUMMARY)
        .await?)
}

async fn check_summary(core: &Core, n: u64) -> Result<()> {
    let result = core
        .invoke(req("brief.show", json!({})), Origin::Cli)
        .await?
        .result;
    let total = &result["result"];
    assert_eq!(total["requests"], n);
    assert_eq!(total["input"], n * 73);
    assert_eq!(total["output"], n * 19);
    Ok(())
}

async fn queue(core: &Core) -> Result<(String, u64, Value)> {
    let pending = core
        .service(
            &req("telemetry.pending", json!({"lane":"usage"})),
            &core.node.id,
            None,
        )
        .await?;
    let db = Connection::open_with_flags(
        core.store().home().join("data/sync/delivery.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let (cursor,count) = db.query_row(
        "SELECT cursor,(SELECT count(*) FROM outbox) FROM lanes WHERE app='sample' AND lane='usage'",
        [],
        |row| Ok((row.get(0)?,row.get(1)?)),
    )?;
    Ok((cursor, count, pending))
}

#[tokio::test]
#[ignore = "requires explicitly selected v1 telemetry, sync and pricing programs"]
async fn ledger_notifications_are_lossy_and_never_acknowledge_the_outbox() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::open(&tmp.path().join("state"))?;
    let node = store.identity(Some(Role::Node), Some("fixture"))?;
    let core = Core::open(store, node, programs()?, grants(false)).await?;
    core.pin_hub("offline-fixture".into())?;
    reader(&core, tmp.path()).await?;
    let mut events = subscribe(&core).await?;
    let sync = req("telemetry.sync", json!({"usage":true,"quota":false}));
    let receipt = core.service(&sync, &core.node.id, None).await?;
    assert_eq!(receipt["status"], "ok", "{receipt}");
    let before = queue(&core).await?;
    assert_eq!(before.0, "sample-1");
    assert_eq!(before.1, 1);
    assert!(before.2["digest"].is_string());
    assert_eq!(
        timeout(Duration::from_secs(3), events.changed()).await??,
        ServiceEvent::Invalidated
    );
    check_summary(&core, 1).await?;
    let replay = req("telemetry.ingest", json!({"records":requests(1)}));
    let duplicate = core.service(&replay, &core.node.id, None).await?;
    assert_eq!(duplicate["duplicates"], 1);
    assert!(futures_util::poll!(pin!(events.changed())).is_pending());
    let next = req("telemetry.ingest", json!({"records":requests(2)}));
    let added = core.service(&next, &core.node.id, None).await?;
    assert_eq!(added["inserted"], 1);
    drop(events);
    let mut fresh = subscribe(&core).await?;
    assert!(futures_util::poll!(pin!(fresh.changed())).is_pending());
    check_summary(&core, 2).await?;
    assert_eq!(queue(&core).await?, before);
    let ack = req(
        "telemetry.ack",
        json!({"lane":"usage","id":before.2["id"],"digest":before.2["digest"]}),
    );
    assert_eq!(
        core.service(&ack, &core.node.id, None).await?["acknowledged"],
        true
    );
    let after = queue(&core).await?;
    assert_eq!(after.0, "sample-1");
    assert_eq!(after.1, 0);
    assert!(after.2["id"].is_null());
    assert!(futures_util::poll!(pin!(fresh.changed())).is_pending());
    Ok(())
}
