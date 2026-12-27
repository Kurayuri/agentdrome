use super::*;

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn local_writes_notify_only_the_selected_instance_and_never_execute_a_read()
-> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    let first = f.subscription("default").await;
    let other = f.subscription("other").await;
    f.write("default", PRIMARY).await?;
    f.wait("default-ledger.updated", 1).await;
    f.write("default", SECOND).await?;
    f.write("other", PRIMARY).await?;
    f.wait("other-ledger.updated", 1).await;
    assert_eq!(f.count("default-ledger.updated"), 1);
    assert_eq!(f.count("default-service.ready"), 0);
    assert_eq!(f.count("other-service.ready"), 0);
    assert_eq!(f.count("default-leak") + f.count("other-leak"), 0);
    assert!(!f.core.store.home().join("reads").exists());
    server.shutdown().await?;
    assert!(!first.active() && !other.active());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn one_hundred_hot_rebindings_emit_one_readiness_hint_each_without_restarting()
-> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    let mut current = f.subscription("default").await;
    let other = f.subscription("other").await;
    let first = f.help().await?;
    for step in 1..=100 {
        let next = if step % 2 == 1 {
            "alternate"
        } else {
            "primary"
        };
        f.bind("default", next).await?;
        assert!(!current.active(), "old generation at step {step}");
        f.wait("default-service.ready", step).await;
        current = f.subscription("default").await;
        assert!(other.active(), "unrelated scope at step {step}");
        assert_eq!(f.count("other-service.ready"), 0);
        assert_eq!(f.help().await?, first);
    }
    f.write("default", PRIMARY).await?;
    f.wait("default-ledger.updated", 1).await;
    assert_eq!(f.count("default-service.ready"), 100);
    assert_eq!(f.count("default-open"), 1);
    assert_eq!(f.count("other-open"), 1);
    assert!(!f.core.store.home().join("reads").exists());
    server.shutdown().await?;
    assert!(!current.active() && !other.active());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn one_shot_cli_never_opens_a_listener() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let result = f.help().await?;
    assert_eq!(result["mode"], "cli");
    assert_eq!(result["events"], "undefined");
    assert!(f.core.scripts.workers.lock().unwrap().is_empty());
    f.wait("default-closed", 1).await;
    f.write("default", PRIMARY).await?;
    assert_eq!(f.count("default-ledger.updated"), 0);
    assert_eq!(f.count("default-service.ready"), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn provider_loss_and_return_announce_once_without_a_read_while_missing() -> anyhow::Result<()>
{
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    let old = f.subscription("default").await;
    let first = f.help().await?;
    f.manage("plugin.disable", json!({"id":"primary"})).await?;
    assert!(!old.active());
    f.wait("default-service.ready", 1).await;
    assert_eq!(first, f.help().await?);
    let missing = f.subscription("default").await;
    assert!(missing.event(CordisTopic::LedgerUpdated, 23).await.is_err());
    f.manage("plugin.enable", json!({"id":"primary"})).await?;
    f.wait("default-service.ready", 2).await;
    assert!(!missing.active());
    f.write("default", PRIMARY).await?;
    f.wait("default-ledger.updated", 1).await;
    assert_eq!(f.count("default-service.ready"), 2);
    assert_eq!(first, f.help().await?);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn an_unpublished_trial_accepts_no_hint_and_retry_reuses_no_old_revision()
-> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    let old = f.subscription("default").await;
    let registry = f.core.registry.pin().await;
    let staged = f
        .core
        .stage_scripts(&registry, &registry, &["reader".to_owned()], &|| Ok(()))
        .await?;
    assert!(!old.active());
    f.write("default", PRIMARY).await?;
    staged.cancel().await;
    let resumed = f.subscription("default").await;
    assert_eq!(f.count("default-ledger.updated"), 0);
    f.write("default", PRIMARY).await?;
    f.wait("default-ledger.updated", 1).await;
    let lane = f
        .core
        .scripts
        .workers
        .lock()
        .unwrap()
        .get("reader")
        .cloned()
        .unwrap();
    let _busy = lane.lock().await;
    drop(server);
    // Even while cleanup waits for the lane, stops reject late receipts.
    assert!(!resumed.active());
    drop(_busy);
    f.wait("default-closed", 3).await;
    Ok(())
}
