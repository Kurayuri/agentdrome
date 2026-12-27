//! Real Node 24 + Cordis. No plugin receives a parent id, a node or a role.
use super::*;
use agentdrome_contracts::{Call, Phase, Role};
use futures_util::future::join_all;
use std::future::{pending, ready};
use tokio::{
    sync::{Barrier, Notify},
    time::Instant,
};
use uuid::Uuid;

const MODULE: &str = r#"
import { appendFileSync } from 'node:fs'
export function apply(ctx) {
  ctx.ad.handle('sample.read', async (input, request) => {
    const service = request.services['metric.read']
    if (input.pid) return process.pid
    if (input.context) return { version:service.version, phase:request.phase, ...Object.fromEntries(
      ['node','local_node','hub_id','role','parent','call_id'].map(k => [k,Object.hasOwn(request,k)])) }
    if (input.two) return Promise.all([service.call(1), service.call(2)])
    if (input.limit) {
      for (let i = 0; i < 256; i++) await service.call(i)
      return service.call(256).catch(err => err.message)
    }
    if (input.abandon) { service.call(null); return 'detached' }
    if (input.hold) {
      try { return await service.call('blocked') }
      finally { appendFileSync('cancel', String(request.signal.aborted) + '\n') }
    }
    return service.call(input).catch(err => err.message)
  })
}
"#;

pub(super) fn query(instance: &str, input: Value) -> Call {
    Call {
        node: "remote".into(),
        local_node: "local".into(),
        hub_id: Some("upstream".into()),
        app: "sample".into(),
        instance: instance.into(),
        capability: "sample.read".into(),
        phase: Phase::Query,
        role: Role::Node,
        preview: None,
        input,
    }
}

pub(super) fn context<'a>(
    plugin: &'a CordisPlugin,
    call: &'a Call,
    services: &'a [String],
) -> CordisCall<'a> {
    CordisCall {
        plugin,
        call,
        generation: 7,
        id: Uuid::new_v4(),
        deadline: Instant::now() + Duration::from_secs(5),
        services,
        lease: None,
    }
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn parent_and_callback_replies_are_correlated_out_of_order() {
    let f = Fixture::new();
    let plugin = f.script("duplex", MODULE);
    let left = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let right = f.host.mount(&plugin, scope("two", 7)).await.unwrap();
    let services = ["metric.read".to_owned()];
    let held = &Notify::new();
    let release = &Notify::new();
    let second = &Notify::new();
    let a = query("one", json!({"two":true}));
    let b = query("two", json!(7));
    let slow = left.invoke_scoped(context(&plugin, &a, &services), |params| async move {
        assert_eq!(params["capability"], "metric.read");
        assert_eq!(params.as_object().unwrap().len(), 2);
        if params["input"] == 1 {
            held.notify_one();
            second.notified().await;
            release.notified().await;
            Ok(json!("left-one"))
        } else {
            second.notify_one();
            Ok(json!("left-two"))
        }
    });
    let fast = async {
        held.notified().await;
        let out = right
            .invoke_scoped(context(&plugin, &b, &services), |params| {
                assert_eq!(params, json!({"capability":"metric.read","input":7}));
                ready(Ok(json!("right")))
            })
            .await
            .unwrap();
        assert_eq!(out, "right");
        release.notify_one();
    };
    let (result, ()) = timeout(Duration::from_secs(4), async { tokio::join!(slow, fast) })
        .await
        .unwrap();
    assert_eq!(result.unwrap(), json!(["left-one", "left-two"]));
    let call = query("one", json!({"context":true}));
    let observed = left
        .invoke_scoped(context(&plugin, &call, &services), |_| async {
            unreachable!()
        })
        .await
        .unwrap();
    assert_eq!(
        observed,
        json!({"phase":"query","version":1,"node":false,"local_node":false,
        "hub_id":false,"role":false,"parent":false,"call_id":false})
    );
    left.unmount().await.unwrap();
    right.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn full_invocation_pool_can_still_answer_every_callback() {
    let f = Fixture::new();
    let plugin = f.script("full", MODULE);
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let services = ["metric.read".to_owned()];
    let admitted = &Barrier::new(17);
    let release = &Barrier::new(17);
    let calls = (0..16).map(|i| query("one", json!(i))).collect::<Vec<_>>();
    let work = join_all(calls.iter().map(|call| {
        service.invoke_scoped(context(&plugin, call, &services), |params| async move {
            let value = params["input"].clone();
            admitted.wait().await;
            release.wait().await;
            Ok(value)
        })
    }));
    let check = async {
        admitted.wait().await;
        let err = service
            .invoke("sample.read", json!({"pid":true}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "cordis_busy");
        release.wait().await;
    };
    let (results, ()) = timeout(Duration::from_secs(4), async { tokio::join!(work, check) })
        .await
        .unwrap();
    for (i, result) in results.into_iter().enumerate() {
        assert_eq!(result.unwrap(), i);
    }
    service.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn dropping_only_one_parent_cancels_its_children_and_keeps_the_worker() {
    let f = Fixture::new();
    let plugin = f.script("drop", MODULE);
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let pid = service
        .invoke("sample.read", json!({"pid":true}))
        .await
        .unwrap();
    let services = ["metric.read".to_owned()];
    let call = query("one", json!({"hold":true}));
    let arrived = Notify::new();
    let guard = Arc::new(());
    let child = Arc::downgrade(&guard);
    let mut guard = Some(guard);
    {
        let mut held = Box::pin(
            service.invoke_scoped(context(&plugin, &call, &services), |_| {
                arrived.notify_one();
                let token = guard.take().unwrap();
                async move {
                    let _token = token;
                    pending().await
                }
            }),
        );
        tokio::select! {
            _ = arrived.notified() => {}
            other = &mut held => panic!("expected blocked handler, got {other:?}"),
        }
    }
    assert!(child.upgrade().is_none());
    let log = f.data(&plugin.id).join("cancel");
    timeout(Duration::from_secs(2), async {
        while !log.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(log).unwrap(), "true\n");
    let abandoned = query("one", json!({"abandon":true}));
    let err = service
        .invoke_scoped(context(&plugin, &abandoned, &services), |_| pending())
        .await
        .unwrap_err();
    assert_eq!(err.code, "cordis_invoke_failed");
    assert_eq!(
        service
            .invoke("sample.read", json!({"pid":true}))
            .await
            .unwrap(),
        pid
    );
    service.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn draining_a_scope_allows_its_admitted_calls_to_finish_in_another_scope() {
    let f = Fixture::new();
    let plugin = f.script("drain", MODULE);
    let old = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let initial = old
        .invoke("sample.read", json!({"pid":true}))
        .await
        .unwrap();
    let services = ["metric.read".to_owned()];
    let started = &Notify::new();
    let call = query("one", json!(1));
    let work = old.invoke_scoped(context(&plugin, &call, &services), |_| async {
        started.notify_one();
        // Wait for the lifecycle operation to start draining the old scope.
        loop {
            if let Err(error) = old.invoke("sample.read", json!({"pid":true})).await {
                assert_eq!(error.code, "cordis_stale_generation");
                break;
            }
            tokio::task::yield_now().await;
        }
        let other = f.host.mount(&plugin, scope("two", 7)).await?;
        let pid = other.invoke("sample.read", json!({"pid":true})).await?;
        other.unmount().await?;
        Ok(pid)
    });
    let dispose = async {
        started.notified().await;
        old.unmount().await.unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(3), async {
        tokio::join!(work, dispose)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), initial);
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn read_only_calls_do_not_extend_the_deadline_or_disclose_callback_errors() {
    let f = Fixture::new();
    let plugin = f.script("limits", MODULE);
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let services = ["metric.read".to_owned()];
    let call = query("one", json!({}));
    let mut limited = context(&plugin, &call, &services);
    limited.deadline = Instant::now() + Duration::from_millis(150);
    let error = service
        .invoke_scoped(limited, |_| pending())
        .await
        .unwrap_err();
    assert_eq!(error.code, "cordis_timeout");
    let detail = service
        .invoke_scoped(context(&plugin, &call, &services), |_| {
            ready(Err(Fault::new("plugin_error", "private error text")))
        })
        .await
        .unwrap();
    assert_eq!(detail, "callback_failed");
    let huge = service
        .invoke_scoped(context(&plugin, &call, &services), |_| {
            ready(Ok(Value::String(
                "p".repeat(agentdrome_contracts::MAX_FRAME),
            )))
        })
        .await
        .unwrap();
    assert_eq!(huge, "size_limit");
    let mut calls = 0;
    let probe = query("one", json!({"limit":true}));
    let result = service
        .invoke_scoped(context(&plugin, &probe, &services), |params| {
            assert_eq!(params["input"], calls);
            calls += 1;
            ready(Ok(Value::Null))
        })
        .await
        .unwrap();
    assert_eq!(result, "busy");
    assert_eq!(calls, 256);
    service.unmount().await.unwrap();
}
