use super::*;
use agentdrome_contracts::Invoke;
use serde_json::Value;
use std::{
    future::pending,
    sync::{Barrier, atomic::AtomicUsize},
    time::Duration,
};
use tokio::time::timeout;

fn key() -> ServiceKey {
    ServiceKey::for_request(
        "node",
        &Invoke::new("sample.read", Value::Null).app("demo"),
        "sample",
        1,
    )
}

#[tokio::test]
async fn one_hundred_cycles_hold_one_subscription_and_reject_every_late_release() {
    let resources = Resources::default();
    let key = key();
    let closed = Arc::new(AtomicUsize::new(0));
    let mut old: Option<Token> = None;
    for generation in 1..=100 {
        let current = resources.activate(&key, generation).unwrap();
        assert!(resources.activate(&key, generation).is_err());
        assert!(resources.activate(&key, generation + 1).is_err());
        assert!(resources.get(&key, generation - 1).is_none());
        let mirror = resources.get(&key, generation).unwrap();
        let count = closed.clone();
        let token = current
            .subscription("service.ready", move || {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        assert!(mirror.subscription("service.ready", || panic!()).is_err());
        let task = current.task("watcher", pending()).unwrap();
        assert!(mirror.task("watcher", pending()).is_err());
        let disposer = current.release("connection", || Ok(())).unwrap();
        assert!(mirror.release_async("connection", pending).is_err());
        assert_eq!(resources.0.slots.lock().unwrap()[&key].entries.len(), 3);
        if let Some(previous) = old.take() {
            previous.retire().finish().await.unwrap();
            resources
                .retire(&key, generation - 1)
                .finish()
                .await
                .unwrap();
        }
        assert!(token.active() && task.active() && disposer.active());
        let work = resources.retire(&key, generation);
        assert!(!token.active() && !task.active() && !disposer.active());
        assert!(!mirror.active());
        assert!(mirror.release("late", || panic!()).is_err());
        assert!(resources.0.slots.lock().unwrap().is_empty());
        work.finish().await.unwrap();
        resources.retire(&key, generation).finish().await.unwrap();
        assert_eq!(closed.load(Ordering::SeqCst), generation as usize);
        old = Some(token);
    }
}

#[tokio::test]
async fn keys_isolate_every_dimension_and_reused_names_have_new_tokens() {
    let primary = key();
    let keys = [
        primary.clone(),
        ServiceKey {
            node: "other".into(),
            ..primary.clone()
        },
        ServiceKey {
            app: "other".into(),
            ..primary.clone()
        },
        ServiceKey {
            instance: "other".into(),
            ..primary.clone()
        },
        ServiceKey {
            plugin: "other".into(),
            ..primary.clone()
        },
        ServiceKey {
            capability: "other.read".into(),
            ..primary.clone()
        },
        ServiceKey {
            version: 2,
            ..primary.clone()
        },
    ];
    let resources = Resources::default();
    let tokens = keys
        .iter()
        .map(|key| {
            resources
                .activate(key, 7)
                .unwrap()
                .subscription("service.ready", || Ok(()))
                .unwrap()
        })
        .collect::<Vec<_>>();
    let current = resources.get(&primary, 7).unwrap();
    let old = tokens[0].retire();
    let second = current.subscription("service.ready", || Ok(())).unwrap();
    tokens[0].retire().finish().await.unwrap();
    old.finish().await.unwrap();
    assert!(second.active());
    resources.retire(&primary, 7).finish().await.unwrap();
    let restarted = resources.activate(&primary, 7).unwrap();
    let third = restarted.subscription("service.ready", || Ok(())).unwrap();
    second.retire().finish().await.unwrap();
    assert!(!current.active());
    assert!(current.subscription("late", || panic!()).is_err());
    assert!(third.active());
    assert!(tokens[1..].iter().all(Token::active));
    drop(resources);
    assert!(!third.active());
    assert!(!tokens[1..].iter().any(Token::active));
}

#[test]
fn concurrent_admission_and_removal_each_have_one_winner() {
    let resources = Resources::default();
    let current = resources.activate(&key(), 1).unwrap();
    let releases = Arc::new(AtomicUsize::new(0));
    let gate = &Barrier::new(8);
    let registered = &current;
    let mut tokens = std::thread::scope(|scope| {
        let handles = (0..8)
            .map(|_| {
                let count = releases.clone();
                scope.spawn(move || {
                    gate.wait();
                    registered.subscription("service.ready", move || {
                        count.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap().ok())
            .collect::<Vec<_>>()
    });
    assert_eq!(tokens.len(), 1);
    let token = tokens.pop().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                gate.wait();
                drop(token.retire());
            });
        }
    });
    assert!(!token.active());
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn callback_and_rejected_destructor_can_reenter_registry_without_locks() {
    struct Check(Weak<Registry>);
    impl Drop for Check {
        fn drop(&mut self) {
            let registry = self.0.upgrade().unwrap();
            assert!(registry.slots.try_lock().is_ok());
        }
    }
    let resources = Resources::default();
    let scope = resources.activate(&key(), 1).unwrap();
    let callback = scope.clone();
    let token = scope
        .release("external", move || {
            let registry = callback.registry.upgrade().unwrap();
            assert!(registry.slots.try_lock().is_ok());
            assert!(callback.release("after", || Ok(())).is_ok());
            Ok(())
        })
        .unwrap();
    let rejected = Check(scope.registry.clone());
    assert!(
        scope
            .release("external", move || {
                drop(rejected);
                Ok(())
            })
            .is_err()
    );
    drop(token.retire());
    assert!(scope.release("after", || Ok(())).is_err());
}

#[tokio::test]
async fn tasks_stop_before_waiting_and_rejected_work_is_never_polled() {
    let resources = Resources::default();
    let scope = resources.activate(&key(), 1).unwrap();
    let (start, running) = oneshot::channel();
    let (guard, stopped) = oneshot::channel::<()>();
    let token = scope
        .task("watch", async move {
            let _guard = guard;
            let _ = start.send(());
            pending().await
        })
        .unwrap();
    running.await.unwrap();
    let invoked = Arc::new(AtomicBool::new(false));
    let mark = invoked.clone();
    assert!(
        scope
            .task("watch", async move {
                mark.store(true, Ordering::SeqCst);
                Ok(())
            })
            .is_err()
    );
    let cleanup = resources.retire(&key(), 1);
    assert!(!token.active());
    assert!(
        timeout(Duration::from_secs(1), stopped)
            .await
            .unwrap()
            .is_err()
    );
    cleanup.finish().await.unwrap();
    assert!(!invoked.load(Ordering::SeqCst));
}

#[tokio::test]
async fn mixed_releases_run_in_reverse_order_despite_errors_and_panics() {
    let resources = Resources::default();
    let scope = resources.activate(&key(), 1).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = log.clone();
    scope
        .release("first", move || {
            first.lock().unwrap().push(1);
            Ok(())
        })
        .unwrap();
    let second = log.clone();
    scope
        .release_async("second", move || async move {
            tokio::task::yield_now().await;
            second.lock().unwrap().push(2);
            Err(Fault::new("private", "private error text"))
        })
        .unwrap();
    assert!(scope.release("second", || panic!()).is_err());
    let third = log.clone();
    scope
        .subscription("third", move || {
            third.lock().unwrap().push(3);
            panic!("cleanup panic")
        })
        .unwrap();
    let fourth = log.clone();
    scope
        .release_async("fourth", move || async move {
            fourth.lock().unwrap().push(4);
            Ok(())
        })
        .unwrap();
    let error = resources.retire(&key(), 1).finish().await.unwrap_err();
    assert_eq!(error.code, "cleanup_failed");
    assert!(!error.message.contains("private"));
    assert_eq!(*log.lock().unwrap(), [4, 3, 2, 1]);
    resources.retire(&key(), 1).finish().await.unwrap();
}

#[tokio::test]
async fn cancellation_of_the_waiter_does_not_cancel_ordered_cleanup() {
    let resources = Resources::default();
    let scope = resources.activate(&key(), 1).unwrap();
    let (last, done) = oneshot::channel();
    scope
        .release("last", move || {
            let _ = last.send(());
            Ok(())
        })
        .unwrap();
    let (first, started) = oneshot::channel();
    let (finish, wait) = oneshot::channel();
    scope
        .release_async("first", move || async move {
            let _ = first.send(());
            let _ = wait.await;
            Ok(())
        })
        .unwrap();
    let mut drain = Box::pin(resources.retire(&key(), 1).finish());
    tokio::select! {
        result = &mut drain => panic!("unexpected completion {result:?}"),
        _ = started => {}
    }
    drop(drain);
    finish.send(()).unwrap();
    timeout(Duration::from_secs(1), done)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn capacity_returns_when_the_exact_resource_closes() {
    let resources = Resources::default();
    let scope = resources.activate(&key(), 1).unwrap();
    let first = scope.release("first", || Ok(())).unwrap();
    for index in 1..MAX_RESOURCES {
        scope.release(&format!("entry-{index}"), || Ok(())).unwrap();
    }
    let rejected = scope.subscription("full", || panic!()).err().unwrap();
    assert_eq!(rejected.code, "busy");
    first.retire().finish().await.unwrap();
    assert!(scope.subscription("full", || Ok(())).unwrap().active());
}
