//! The peer consumes one byte of the callback result and stops reading, so a
//! two MiB reply cannot have been written atomically to its private pipe.
use super::{
    duplex::{context, query},
    peer::fixture,
    *,
};
use crate::{Bundled, Grants, Store, registry::Registry};
use agentdrome_contracts::{Capability, Effect, Invoke, Manifest};
use std::future::ready;

async fn started(data: &Path) -> u32 {
    timeout(Duration::from_secs(4), async {
        loop {
            if let Some(pid) = fs::read_to_string(data.join("partial"))
                .ok()
                .and_then(|text| text.parse().ok())
            {
                return pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn exercise(withdraw: bool) {
    let f = fixture();
    let store = Store::open(&f.root.path().join("registry")).unwrap();
    let exe = f.root.path().join("meter");
    fs::write(&exe, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = Manifest::new("meter", "Meter", "").capability(Capability::new(
        "metric.read",
        "Read",
        Effect::Read,
    ));
    let mut registry = Registry::load(
        &store,
        vec![Bundled::fixture(exe, manifest)],
        &Grants::default(),
    )
    .await
    .unwrap();
    let plugin = f.plugin("partial");
    let dir = f.data("partial");
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let call = query("one", json!({}));
    let names = ["metric.read".to_owned()];
    let mut request = context(&plugin, &call, &names);
    let lease = registry.lease(&plugin.id);
    lease.include("meter").unwrap();
    request.lease = Some(lease.clone());
    let pid;
    {
        let mut first = Box::pin(service.invoke_scoped(request, |_| {
            ready(Ok(Value::String("x".repeat(2 * 1024 * 1024))))
        }));
        pid = tokio::select! {
            value = &mut first => panic!("callback should be paused, got {value:?}"),
            pid = started(&dir) => pid,
        };
        if withdraw {
            for method in ["plugin.disable", "plugin.enable"] {
                registry
                    .manage(&store, &Invoke::new(method, json!({"id":"meter"})), true)
                    .unwrap();
            }
            assert_eq!(lease.check().unwrap_err().code, "forbidden");
            assert_eq!(first.await.unwrap_err().code, "forbidden");
        }
    }
    fs::write(dir.join("drain"), "resume").unwrap();
    if withdraw {
        reaped(&json!({"pid":pid})).await;
        assert!(!dir.join("complete").exists());
        assert!(
            service
                .invoke("sample.read", json!({"retry":true}))
                .await
                .is_err()
        );
    } else {
        let second = service.invoke("sample.read", json!({"retry":true}));
        assert_eq!(
            timeout(Duration::from_secs(3), second)
                .await
                .unwrap()
                .unwrap(),
            pid
        );
        assert!(dir.join("complete").exists());
        service.unmount().await.unwrap();
    }
}

#[tokio::test]
async fn cancellation_preserves_framing_without_restarting_the_worker() {
    exercise(false).await;
}

#[tokio::test]
async fn withdrawing_a_callback_provider_prevents_finishing_a_buffered_reply() {
    exercise(true).await;
}
