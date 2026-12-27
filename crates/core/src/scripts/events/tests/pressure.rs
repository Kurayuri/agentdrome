use super::*;

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn a_slow_listener_coalesces_dirty_bits_without_blocking_other_activity() -> anyhow::Result<()>
{
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    f.subscription("default").await;
    f.subscription("other").await;
    fs::write(f.data.join("default-slow"), "")?;
    f.write("default", PRIMARY).await?;
    f.wait("default-started", 1).await;
    for _ in 0..20 {
        f.write("default", PRIMARY).await?;
    }
    f.write("other", PRIMARY).await?;
    f.wait("other-second", 1).await;
    let help = timeout(Duration::from_secs(1), f.help()).await??;
    assert_eq!(help["mode"], "service");
    assert_eq!(f.count("default-second"), 0);
    fs::write(f.data.join("default-release"), "")?;
    f.wait("default-second", 2).await;
    server.shutdown().await?;
    assert_eq!(f.count("default-ledger.updated"), 2);
    assert_eq!(f.count("default-second"), 2);
    assert_eq!(f.count("other-ledger.updated"), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn revoked_subscription_rejects_queued_work_and_late_receipts_even_after_regrant()
-> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    let old = f.subscription("default").await;
    fs::write(f.data.join("default-observe-retire"), "")?;
    fs::write(f.data.join("default-slow"), "")?;
    f.write("default", PRIMARY).await?;
    f.wait("default-started", 1).await;
    f.write("default", PRIMARY).await?;
    f.grant(false).await?;
    assert!(!old.active());
    f.wait("default-retiring", 1).await;
    fs::write(f.data.join("default-release"), "")?;
    f.help().await?;
    f.write("default", PRIMARY).await?;
    assert!(old.event(CordisTopic::LedgerUpdated, 42).await.is_err());
    assert_eq!(f.count("default-second"), 0);
    assert_eq!(f.count("default-service.ready"), 0);
    f.grant(true).await?;
    let fresh = f.subscription("default").await;
    f.wait("default-service.ready", 1).await;
    assert!(fresh.active() && !old.active());
    f.write("default", PRIMARY).await?;
    f.wait("default-second", 1).await;
    assert_eq!(f.count("default-ledger.updated"), 2);
    f.manage("plugin.disable", json!({"id":"reader"})).await?;
    assert!(!fresh.active());
    f.wait("default-closed", 1).await;
    f.write("default", PRIMARY).await?;
    server.shutdown().await?;
    assert_eq!(f.count("default-second"), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn event_callbacks_cannot_borrow_a_concurrent_querys_parent() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let server = f.core.start_script_services();
    f.subscription("default").await;
    let owner = f.core.clone();
    let call = tokio::spawn(async move {
        let req = Invoke::new("reader.query", json!({"borrow":true})).app("demo");
        owner.invoke(req, Origin::Local).await
    });
    f.wait("default-borrowed", 1).await;
    f.write("default", PRIMARY).await?;
    f.wait("default-finished", 1).await;
    assert_eq!(call.await??.result, "ok");
    assert_eq!(f.count("default-refused"), 1);
    assert_eq!(f.count("default-escaped"), 0);
    assert!(!f.core.store.home().join("reads").exists());
    server.shutdown().await?;
    Ok(())
}
