use super::*;

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn a_provider_restart_withdraws_and_restores_only_its_dependent_handler() -> anyhow::Result<()>
{
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    wait(&core, "other", "ready").await;
    let independent = invoke(&core, "sample", json!({})).await?;
    let query = Invoke::new("sample.dependent", json!({}));
    let changes = core.store.home().join("cordis/sample/changes");
    let count = || {
        fs::read_to_string(&changes)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let host = &core;
    let request = &query;
    let changed = |expected, mounted| async move {
        timeout(Duration::from_secs(5), async {
            loop {
                let n = count();
                assert!(n <= expected, "duplicate readiness notification");
                if n == expected
                    && let Some(names) = host.scripts.acknowledged(request).unwrap().get("sample")
                {
                    assert!(names.iter().any(|name| name == "sample.read"));
                    assert_eq!(names.contains(&request.capability), mounted);
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    allow_other(&core, true).await?;
    changed(1, true).await;
    assert!(invoke(&core, "other", json!({"pipe":true})).await.is_err());
    changed(2, false).await;
    changed(3, true).await;
    assert_eq!(invoke(&core, "sample", json!({})).await?, independent);
    assert_eq!(core.invoke(query, Origin::Local).await?.result, "granted");
    assert_eq!(restarts(&core, "sample"), 0);
    assert_eq!(restarts(&core, "other"), 1);
    server.shutdown().await?;
    assert_eq!(count(), 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn automatic_restart_is_scoped_and_never_replays_a_call() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    let first = invoke(&core, "sample", json!({})).await?;
    let other = invoke(&core, "other", json!({})).await?;
    let data = core.store.home().join("cordis/sample");
    assert_ne!(first["pid"], other["pid"]);
    assert!(
        invoke(&core, "sample", json!({"crash":true}))
            .await
            .is_err()
    );
    let failed = wait(&core, "sample", "backoff").await;
    assert_eq!(failed["attempts"], 0);
    assert!(!failed["retryable"].as_bool().unwrap());
    assert!(invoke(&core, "sample", json!({})).await.is_err());
    assert_eq!(invoke(&core, "other", json!({})).await?, other);
    wait(&core, "sample", "ready").await;
    assert_eq!(fs::read_to_string(data.join("calls"))?.lines().count(), 2);
    let second = invoke(&core, "sample", json!({})).await?;
    assert_ne!(first["pid"], second["pid"]);
    assert_ne!(first["generation"], second["generation"]);
    assert_eq!(invoke(&core, "other", json!({})).await?, other);
    assert_eq!(restarts(&core, "sample"), 1);
    assert_eq!(restarts(&core, "other"), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn three_failed_restarts_pause_until_authorized_manual_retry() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    let dir = core.store.home().join("cordis/sample");
    crate::private_dir(&dir)?;
    fs::write(dir.join("reject"), "")?;
    let server = core.start_script_services();
    let other = invoke(&core, "other", json!({})).await?;
    let failed = wait(&core, "sample", "paused").await;
    assert_eq!(failed["attempts"], 3);
    assert_eq!(failed["retryable"], true);
    assert_eq!(failed["scopes"], 0);
    assert!(!failed.to_string().contains("private-test"));
    let epoch = failed["generation"].as_u64().unwrap();
    assert!(
        core.retry_script("sample", epoch - 1, |_| Ok(()))
            .await
            .is_err()
    );
    assert!(core.retry_script("other", epoch, |_| Ok(())).await.is_err());
    assert!(
        core.retry_script("sample", epoch, |_| Err(Fault::new("forbidden", "denied")))
            .await
            .is_err()
    );
    // A candidate may start independently. A failed activation may not
    // reset (or spend) the old component's manual-retry budget.
    let old = core.registry.pin().await;
    assert!(
        core.stage_scripts(&old, &old, &["sample".into()], &|| Ok(()))
            .await
            .is_err()
    );
    assert_eq!(wait(&core, "sample", "paused").await["attempts"], 3);
    fs::remove_file(dir.join("reject"))?;
    // Neither diagnostics, a user call, nor an unrelated publication may
    // bypass the manual-retry requirement.
    core.diagnose().await?;
    assert!(invoke(&core, "sample", json!({})).await.is_err());
    assert_eq!(invoke(&core, "other", json!({})).await?, other);
    assert_eq!(restarts(&core, "sample"), 0);
    manage(&core, "plugin.disable", "other").await?;
    let paused = wait(&core, "sample", "paused").await;
    assert!(
        core.retry_script("sample", epoch, |_| Ok(()))
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(dir.join("mounts"))?.lines().count(), 5);
    let generation = paused["generation"].as_u64().unwrap();
    let checks = AtomicU8::new(0);
    let denied = core
        .retry_script("sample", generation, |_| {
            if checks.fetch_add(1, Ordering::Relaxed) == 0 {
                Ok(())
            } else {
                Err(Fault::new("forbidden", "revoked"))
            }
        })
        .await
        .unwrap_err();
    assert_eq!(denied.code, "forbidden");
    assert_eq!(fs::read_to_string(dir.join("mounts"))?.lines().count(), 5);
    let recovered = core.retry_script("sample", generation, |_| Ok(())).await?;
    assert_eq!(recovered["state"], "ready");
    assert_eq!(recovered["attempts"], 0);
    assert_eq!(restarts(&core, "sample"), 1);
    assert_eq!(fs::read_to_string(dir.join("mounts"))?.lines().count(), 6);
    assert!(
        core.retry_script("sample", generation, |_| Ok(()))
            .await
            .is_err()
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn a_stalled_mount_does_not_prevent_another_plugins_disposal() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    let dir = core.store.home().join("cordis/sample");
    crate::private_dir(&dir)?;
    fs::write(dir.join("stall"), "")?;
    let server = core.start_script_services();
    wait(&core, "other", "ready").await;
    timeout(Duration::from_secs(2), async {
        while !dir.join("mounts").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    manage(&core, "plugin.disable", "other").await?;
    timeout(Duration::from_secs(2), async {
        while !core.store.home().join("cordis/other/closed").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    fs::remove_file(dir.join("stall"))?;
    wait(&core, "sample", "ready").await;
    assert_eq!(restarts(&core, "other"), 0);
    assert!(invoke(&core, "other", json!({})).await.is_err());
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn dropping_a_stuck_invocation_allows_bounded_recovery_of_only_that_worker()
-> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    let other = invoke(&core, "other", json!({})).await?;
    let first = invoke(&core, "sample", json!({})).await?;
    let caller = core.clone();
    let task = tokio::spawn(async move { invoke(&caller, "sample", json!({"stuck":true})).await });
    let calls = core.store.home().join("cordis/sample/calls");
    timeout(Duration::from_secs(3), async {
        while fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .count()
            < 2
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(invoke(&core, "other", json!({})).await?, other);
    wait(&core, "sample", "backoff").await;
    wait(&core, "sample", "ready").await;
    let second = invoke(&core, "sample", json!({})).await?;
    assert_ne!(first["pid"], second["pid"]);
    assert_eq!(restarts(&core, "sample"), 1);
    assert_eq!(fs::read_to_string(calls)?.lines().count(), 3);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn broken_pipe_recovers_requested_scopes_and_disabling_preempts_backoff() -> anyhow::Result<()>
{
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    wait(&core, "sample", "ready").await;
    let mut wildcard = Invoke::new("sample.read", json!({})).app("demo");
    wildcard.instance = "alternate".into();
    let first = core.invoke(wildcard.clone(), Origin::Local).await?.result;
    let pipe = timeout(
        Duration::from_secs(3),
        invoke(&core, "sample", json!({"pipe":true})),
    )
    .await?;
    assert!(pipe.is_err());
    wait(&core, "sample", "backoff").await;
    let recovered = wait(&core, "sample", "ready").await;
    assert_eq!(recovered["scopes"], 2);
    let second = core.invoke(wildcard, Origin::Local).await?.result;
    assert_eq!(second["instance"], "alternate");
    assert_ne!(first["pid"], second["pid"]);
    assert_ne!(first["generation"], second["generation"]);
    assert!(
        invoke(&core, "sample", json!({"crash":true}))
            .await
            .is_err()
    );
    let failed = wait(&core, "sample", "backoff").await;
    assert_eq!(failed["attempts"], 1);
    let mounts = core.store.home().join("cordis/sample/mounts");
    let before = fs::read_to_string(&mounts)?;
    manage(&core, "plugin.disable", "sample").await?;
    sleep(Duration::from_millis(2400)).await;
    assert_eq!(fs::read_to_string(&mounts)?, before);
    assert_eq!(status(&core, "sample"), Value::Null);
    assert!(invoke(&core, "sample", json!({})).await.is_err());
    assert_eq!(restarts(&core, "sample"), 1);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn a_recovered_worker_cannot_reuse_a_withdrawn_provider() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    allow_other(&core, true).await?;
    let server = core.start_script_services();
    let query = Invoke::new("sample.dependent", json!({}));
    assert_eq!(
        core.invoke(query.clone(), Origin::Local).await?.result,
        "granted"
    );
    assert!(
        invoke(&core, "sample", json!({"crash":true}))
            .await
            .is_err()
    );
    wait(&core, "sample", "backoff").await;
    allow_other(&core, false).await?;
    wait(&core, "sample", "ready").await;
    assert!(core.invoke(query.clone(), Origin::Local).await.is_err());
    let live = invoke(&core, "sample", json!({})).await?;
    allow_other(&core, true).await?;
    assert_eq!(core.invoke(query, Origin::Local).await?.result, "granted");
    assert_eq!(invoke(&core, "sample", json!({})).await?, live);
    assert_eq!(restarts(&core, "sample"), 1);
    server.shutdown().await?;
    Ok(())
}
