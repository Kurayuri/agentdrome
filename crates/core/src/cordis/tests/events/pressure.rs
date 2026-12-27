use super::*;

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn eight_blocked_listeners_leave_calls_and_disposal_operational() -> anyhow::Result<()> {
    let f = Fixture::new();
    let plugin = f.script("updates", ENTRY);
    let data = f.data("updates");
    let mut services = vec![];
    let mut subscriptions = vec![];
    for i in 0..=8 {
        let service = mount(&f, &plugin, &format!("slow{i}")).await;
        subscriptions.push(service.subscribe(1, BOTH).await?);
        services.push(service);
    }
    let mut tasks = vec![];
    for (i, sub) in subscriptions.iter().take(8).enumerate() {
        let copy = sub.clone();
        tasks.push(tokio::spawn(
            async move { copy.event(ServiceReady, 1).await },
        ));
        wait_for(&data.join(format!("started-slow{i}"))).await;
    }
    assert_eq!(
        subscriptions[8]
            .event(LedgerUpdated, 1)
            .await
            .unwrap_err()
            .code,
        "cordis_busy"
    );
    assert_eq!(
        services[8].invoke("sample.read", Value::Null).await?,
        json!(["service", "function"])
    );
    // Cancelling the producer leaves a single exact remote unsubscribe.
    let abandoned = tasks.remove(0);
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    assert!(!subscriptions[0].active());
    let mut pending = std::pin::pin!(subscriptions[0].unsubscribe());
    assert!(futures_util::poll!(&mut pending).is_pending());
    fs::write(data.join("release"), "")?;
    pending.await?;
    for task in tasks {
        assert!(task.await??);
    }
    assert!(subscriptions[8].event(LedgerUpdated, 1).await?);
    assert_eq!(fs::read_to_string(data.join("ledger.updated"))?, "slow8\n");
    services[0].reconcile(2, vec![]).await?;
    let new = services[0].subscribe(2, BOTH).await?;
    subscriptions[0].unsubscribe().await?;
    assert!(new.event(LedgerUpdated, 1).await?);
    for service in services {
        service.unmount().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn listener_failure_is_sanitized_and_cannot_replay_a_sequence() -> anyhow::Result<()> {
    let f = Fixture::new();
    let service = mount(&f, &f.script("updates", ENTRY), "failure").await;
    let sub = service.subscribe(1, BOTH).await?;
    let fault = sub.event(ServiceReady, 1).await.unwrap_err();
    assert_eq!(fault.code, "cordis_invoke_failed");
    assert!(!fault.message.contains("private"));
    assert!(!sub.event(ServiceReady, 1).await?);
    assert!(sub.event(LedgerUpdated, 2).await?);
    service.unmount().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn a_stuck_listener_times_out_and_retires_only_its_plugin() -> anyhow::Result<()> {
    let f = Fixture::new();
    let bad = mount(&f, &f.script("bad", ENTRY), "stuck").await;
    let good = mount(&f, &f.script("good", ENTRY), "one").await;
    let sub = bad.subscribe(1, BOTH).await?;
    assert_eq!(
        sub.event(ServiceReady, 1).await.unwrap_err().code,
        "cordis_timeout"
    );
    assert!(!sub.active());
    assert!(
        good.subscribe(1, BOTH)
            .await?
            .event(ServiceReady, 1)
            .await?
    );
    let error = timeout(Duration::from_secs(3), sub.unsubscribe())
        .await?
        .unwrap_err();
    assert_eq!(error.code, "cordis_timeout");
    assert!(bad.ready().is_err());
    assert!(good.ready().is_ok());
    good.unmount().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn supervisor_shutdown_drains_the_listener_before_closing_its_pipe() -> anyhow::Result<()> {
    let f = Fixture::new();
    let service = mount(&f, &f.script("updates", ENTRY), "slow").await;
    let data = f.data("updates");
    let sub = service.subscribe(1, BOTH).await?;
    let producer = sub.clone();
    let event = tokio::spawn(async move { producer.event(ServiceReady, 1).await });
    wait_for(&data.join("started-slow")).await;
    // Even if this waiter leaves, the next one must share the same drain.
    assert!(
        timeout(Duration::from_millis(50), f.host.shutdown())
            .await
            .is_err()
    );
    assert!(!sub.active());
    let mut second = std::pin::pin!(f.host.shutdown());
    assert!(futures_util::poll!(&mut second).is_pending());
    fs::write(data.join("release"), "")?;
    second.await?;
    assert!(event.await?.is_err());
    assert_eq!(fs::read_to_string(data.join("closed"))?, "slow\n");
    Ok(())
}
