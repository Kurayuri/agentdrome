use super::*;

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn one_private_chain_per_root_without_recording_inputs_or_callbacks() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let mut events = core.subscribe();
    invoke(&core, "metric.extra", json!({})).await?;
    let (sender, _receiver) = tokio::sync::mpsc::channel(1);
    let stream = Invoke::new("report.read", json!({})).app("demo");
    core.stream_checked(&stream, "upstream", sender, |_, _, _, _| Ok(()))
        .await?;
    assert!(core.audit_for(Origin::Cli)?.is_empty());

    let secret = "SENSITIVE_ARGUMENT";
    invoke(&core, "report.read", json!({"token":secret})).await?;
    let records = core.audit_for(Origin::Cli)?;
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.app, "demo");
    assert_eq!(record.instance, "default");
    let body = chain(record)?;
    assert_eq!(body["node"], core.node.id);
    assert_eq!(body["omitted"], 0);
    assert_eq!(
        body["steps"],
        json!([
            {"id":0,"parent":null,"plugin":"report","capability":"report.read","phase":"query","runtime":"process_v1","status":"ok"},
            {"id":1,"parent":0,"plugin":"brief","capability":"brief.show","phase":"query","runtime":"cordis","status":"ok"},
            {"id":2,"parent":1,"plugin":"metric","capability":"metric.read","phase":"query","runtime":"process_v1","status":"ok"}
        ])
    );
    assert!(
        invoke(&core, "brief.show", json!({"fail":secret}))
            .await
            .is_err()
    );
    let rows = core.audit_for(Origin::Cli)?;
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0].operation, rows[1].operation);
    assert_ne!(chain(&rows[0])?["steps"][0]["status"], "ok");
    for field in [secret, "total", "upstream", "token", "pid", "input"] {
        assert!(!serde_json::to_string(&rows)?.contains(field));
    }
    for origin in [
        Origin::Local,
        Origin::Remote,
        Origin::Scoped {
            id: uuid::Uuid::new_v4(),
            generation: 0,
            until: std::time::Instant::now(),
        },
    ] {
        assert!(core.audit_for(origin)?.is_empty());
    }
    assert!(events.try_recv().is_err());
    drop(core);
    let reopened = Store::open(&tmp.path().join("state"))?;
    assert_eq!(reopened.audit()?.len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn separate_preview_and_apply_chains_preserve_existing_confirmation() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let req = Invoke::new("report.change", json!({"secret":"private"})).app("demo");
    let server = core.start_script_services();
    let ticket = core.invoke(req, Origin::Local).await?.operation_id.unwrap();
    core.confirm(&ticket, Origin::Local).await?;
    let public = core.audit_for(Origin::Local)?;
    assert_eq!(
        public.iter().map(|e| &*e.status).collect::<Vec<_>>(),
        ["ok", "started", "preview"]
    );
    assert!(public.iter().all(|e| e.operation == public[0].operation));
    let rows = core.audit_for(Origin::Cli)?;
    assert_eq!(rows.len(), 6);
    let contents = serde_json::to_string(&rows)?;
    assert!(!contents.contains(&ticket) && !contents.contains("private"));
    let chains = rows
        .iter()
        .filter(|row| row.status == "cordis_chain")
        .collect::<Vec<_>>();
    assert_eq!(chains.len(), 3);
    assert_eq!(
        chains
            .iter()
            .map(|e| &e.operation)
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );
    for (row, phase) in chains.into_iter().zip(["apply", "preview", "preview"]) {
        assert_ne!(row.operation, public[0].operation);
        let body = chain(row)?;
        assert_eq!(body["steps"][0]["phase"], phase);
        assert_eq!(body["steps"][1]["phase"], "query");
        assert_eq!(body["steps"][2]["phase"], "query");
    }
    server.shutdown().await?;
    drop(core);
    assert_eq!(Store::open(&tmp.path().join("state"))?.audit()?.len(), 6);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn preview_recheck_rejects_a_changed_child_result() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let req = Invoke::new("report.change", json!({})).app("demo");
    // Switching from CLI to a service changes this fixture's preview result.
    let stale = core.invoke(req, Origin::Local).await?.operation_id.unwrap();
    let server = core.start_script_services();
    let error = core.confirm(&stale, Origin::Local).await.err().unwrap();
    assert_eq!(error.code, "conflict");
    let rows = core.audit_for(Origin::Cli)?;
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].status, "failed");
    assert_eq!(chain(&rows[1])?["steps"][0]["phase"], "preview");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn bounded_chain_and_failed_storage_never_replay_calls() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    invoke(&core, "brief.show", json!({"many":true})).await?;
    let rows = core.audit_for(Origin::Cli)?;
    assert_eq!(rows.len(), 1);
    let body = chain(&rows[0])?;
    let steps = body["steps"].as_array().unwrap();
    assert!(steps.len() <= 64);
    assert_eq!(steps.len() as u64 + body["omitted"].as_u64().unwrap(), 71);
    assert!(steps[1..].iter().all(|s| s["parent"] == 0));
    let db = rusqlite::Connection::open(core.store.home().join("host.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT, 'SENSITIVE_DETAIL'); END;")?;
    let result = invoke(&core, "brief.show", json!({})).await.unwrap_err();
    assert_eq!(result.code, "outcome_unknown");
    assert!(!result.message.contains("SENSITIVE_DETAIL"));
    assert_eq!(
        invoke(&core, "brief.show", json!({"bad":true}))
            .await
            .unwrap_err()
            .code,
        "plugin_protocol"
    );
    assert_eq!(
        fs::read_to_string(core.store.home().join("seen"))?
            .lines()
            .count(),
        71
    );
    assert_eq!(core.store.audit()?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn aborting_the_root_finalizes_the_chain_once() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let server = core.start_script_services();
    let data = core.store.home().join("cordis/brief");
    let slow = core.clone();
    let task = tokio::spawn(async move { invoke(&slow, "brief.show", json!({"wait":true})).await });
    timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(data.join("marks"))
            .unwrap_or_default()
            .contains("waiting")
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(core.store.audit()?.is_empty());
    task.abort();
    assert!(
        timeout(Duration::from_secs(2), task)
            .await?
            .unwrap_err()
            .is_cancelled()
    );
    fs::write(data.join("go"), "ok")?;
    server.shutdown().await?;
    let rows = core.audit_for(Origin::Cli)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(chain(&rows[0])?["steps"][0]["status"], "cancelled");
    assert!(!core.store.home().join("seen").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn withdrawal_while_an_audit_writer_waits_prevents_delivery() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let pinned = core.registry.pin().await;
    let db = rusqlite::Connection::open(core.store.home().join("host.sqlite3"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let host = core.clone();
    let task = tokio::spawn(async move { invoke(&host, "brief.show", json!({})).await });
    // A finished root counter proves both the nested result and the normal
    // final lease check completed. Only the terminal audit is still blocked.
    timeout(Duration::from_secs(4), async {
        while !core.runtime_metrics()["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["plugin"] == "brief" && row["succeeded"] == 1)
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(!task.is_finished());
    pinned.revocations.send_modify(|withdrawn| {
        withdrawn.insert("metric".into(), pinned.generation + 1);
    });
    db.execute_batch("COMMIT")?;
    let err = timeout(Duration::from_secs(2), task).await??.unwrap_err();
    assert_eq!(err.code, "forbidden");
    assert_eq!(core.audit_for(Origin::Cli)?.len(), 1);
    Ok(())
}
