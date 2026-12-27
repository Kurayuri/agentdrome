//! Exercise publication through the host's real preview and confirm path.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    sync::oneshot,
    time::{Duration, timeout},
};

async fn open(dir: &tempfile::TempDir) -> anyhow::Result<Arc<Core>> {
    let store = Store::open(&dir.path().join("state"))?;
    let node = store.identity(None, Some("fixture"))?;
    Core::open(store, node, release(), Grants::default()).await
}

async fn generation(core: &Core) -> Outcome<u64> {
    let state = core
        .explain_resolution(json!({
            "app":"demo","instance":"default","version":1,"capability":"probe.read"
        }))
        .await?;
    assert_eq!(state["state"]["availability"], "ready");
    Ok(state["state"]["generation"].as_u64().unwrap())
}

async fn toggle(core: &Arc<Core>, enable: bool) -> Outcome<()> {
    let req = Invoke::new(
        if enable {
            "plugin.enable"
        } else {
            "plugin.disable"
        },
        json!({"id":"linked"}),
    );
    let operation = core.invoke(req, Origin::Cli).await?.operation_id.unwrap();
    core.confirm(&operation, Origin::Cli).await?;
    Ok(())
}

#[tokio::test]
async fn confirmed_changes_retire_only_the_exact_activation() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp).await?;
    let count = Arc::new(AtomicUsize::new(0));
    let req = request("normal");
    let mut previous = None::<crate::ServiceToken>;
    for index in 0..=100 {
        let generation = generation(&core).await?;
        let handle = core.service_resources(&req, "linked", generation).await?;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let active = count.clone();
        let token = handle.subscription("updates", move || {
            assert_eq!(active.fetch_sub(1, Ordering::SeqCst), 1);
            Ok(())
        })?;
        assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
        let again = core.service_resources(&req, "linked", generation).await?;
        assert!(again.subscription("updates", || Ok(())).is_err());
        if let Some(late) = previous.take() {
            late.retire().finish().await?;
            assert!(token.active());
            assert_eq!(count.load(Ordering::SeqCst), 1);
        }
        if index == 100 {
            drop(core);
            assert!(!token.active());
            assert_eq!(count.load(Ordering::SeqCst), 0);
            return Ok(());
        }
        toggle(&core, false).await?;
        assert!(!token.active());
        assert!(handle.release("late", || Ok(())).is_err());
        toggle(&core, true).await?;
        assert!(
            core.service_resources(&req, "linked", generation)
                .await
                .is_err()
        );
        previous = Some(token);
    }
    unreachable!()
}

#[tokio::test]
async fn replacement_waits_for_disposal_and_rechecks_its_generation() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp).await?;
    let req = request("normal");
    let first = generation(&core).await?;
    let mut foreign = req.clone();
    foreign.node = "elsewhere".into();
    let mut wrong = req.clone();
    wrong.instance = "elsewhere".into();
    for (target, provider) in [(&foreign, "linked"), (&wrong, "linked"), (&req, "other")] {
        assert!(
            core.service_resources(target, provider, first)
                .await
                .is_err()
        );
    }
    let handle = core.service_resources(&req, "linked", first).await?;
    let (finish, waiting) = oneshot::channel();
    let (started, closing) = oneshot::channel();
    handle.release_async("slow", move || async move {
        started.send(()).unwrap();
        waiting.await.unwrap();
        Ok(())
    })?;
    toggle(&core, false).await?;
    timeout(Duration::from_secs(2), closing).await??;
    toggle(&core, true).await?;
    let second = generation(&core).await?;
    let mut blocked = std::pin::pin!(core.service_resources(&req, "linked", second));
    assert!(futures_util::poll!(&mut blocked).is_pending());
    toggle(&core, false).await?;
    toggle(&core, true).await?;
    let third = generation(&core).await?;
    let mut current = std::pin::pin!(core.service_resources(&req, "linked", third));
    assert!(futures_util::poll!(&mut current).is_pending());
    finish.send(()).unwrap();
    assert!(blocked.await.is_err());
    assert!(timeout(Duration::from_secs(2), current).await??.active());
    Ok(())
}
