use super::*;
use agentdrome_contracts::{MAX_FRAME, Role};
use serde_json::json;
use std::{
    pin::pin,
    sync::{Condvar, mpsc},
    time::Duration,
};
use tokio::time::timeout;

fn query(input: Value) -> Call {
    Call {
        local_node: "host".into(),
        node: "principal".into(),
        hub_id: None,
        app: "sample".into(),
        instance: "two".into(),
        capability: "sample.read".into(),
        input,
        phase: Phase::Query,
        preview: None,
        role: Role::Node,
    }
}

fn inspect(call: &Call) -> Outcome<Value> {
    match call.input.as_str() {
        Some("refuse") => Err(Fault::new("plugin_error", "Ineligible record")),
        Some("panic") => panic!("internal handler detail"),
        Some("oversize") => Ok(Value::String("x".repeat(MAX_FRAME))),
        Some("oversize fault") => Err(Fault::new("plugin_error", "x".repeat(MAX_FRAME))),
        _ => Ok(json!([
            call.node,
            call.local_node,
            call.instance,
            call.app,
            call.input
        ])),
    }
}

#[tokio::test]
async fn ordinary_refusals_and_invalid_phases_do_not_disable_a_handler() {
    let code = Builtin::new(inspect);
    let mut call = query(json!("refuse"));
    let error = code.invoke(&call).await.unwrap_err();
    assert_eq!(error.code, "plugin_error");
    assert_eq!(error.message, "Ineligible record");
    call.input = json!("panic");
    for phase in [Phase::Apply, Phase::Preview] {
        call.phase = phase;
        assert_eq!(code.invoke(&call).await.unwrap_err().code, "forbidden");
    }
    call.phase = Phase::Query;
    call.preview = Some(Value::Null);
    assert_eq!(code.invoke(&call).await.unwrap_err().code, "forbidden");
    assert_eq!(
        code.invoke(&query(json!(42))).await.unwrap(),
        json!(["principal", "host", "two", "sample", 42]),
    );
}

#[tokio::test]
async fn a_panic_disables_only_its_capability_across_all_snapshots_until_reenabled() {
    let code = Builtin::new(inspect);
    let old = code.clone();
    let mut call = query(json!("panic"));
    let failure = code.invoke(&call).await.unwrap_err();
    assert_eq!(failure.code, "plugin_unavailable");
    assert!(!failure.message.contains("internal handler detail"));
    call.input = Value::Null;
    assert!(old.check(&call.capability).is_err());
    assert!(old.invoke(&call).await.is_err());
    assert!(code.reenabled().invoke(&call).await.is_ok());
    assert!(code.invoke(&call).await.is_err());
    call.capability = "sample.other".into();
    assert!(old.invoke(&call).await.is_ok());
}

#[tokio::test]
async fn compact_frame_bound_includes_escaped_bytes_metadata_result_and_error() {
    let code = Builtin::new(inspect);
    let mut call = query(json!(""));
    let envelope = json!({"jsonrpc":"2.0","id":1,"method":"invoke","params":call,"resolved":{}});
    let room = MAX_FRAME - serde_json::to_vec(&envelope).unwrap().len() - 1;
    call.input = Value::String("x".repeat(room));
    bounds::input(&call).unwrap();
    call.instance.push('x');
    assert_eq!(code.invoke(&call).await.unwrap_err().code, "size_limit");
    call.input = Value::String("\n".repeat(MAX_FRAME / 2));
    assert_eq!(code.invoke(&call).await.unwrap_err().code, "size_limit");
    for selector in ["oversize", "oversize fault"] {
        let error = code.invoke(&query(json!(selector))).await.unwrap_err();
        assert_eq!(error.code, "size_limit");
        assert!(error.message.len() < 128);
    }
    code.invoke(&query(Value::Null)).await.unwrap();
}

#[test]
fn nesting_never_exceeds_the_v1_decoder_limit() {
    let mut call = query(Value::Null);
    for depth in 1..=126 {
        call.input = if depth % 2 == 0 {
            Value::Array(vec![call.input])
        } else {
            Value::Object(serde_json::Map::from_iter([("child".into(), call.input)]))
        };
        if depth >= 125 {
            let bytes = serde_json::to_vec(&json!({"params":call})).unwrap();
            assert_eq!(
                bounds::input(&call).is_ok(),
                serde_json::from_slice::<Value>(&bytes).is_ok()
            );
        }
    }
    assert!(bounds::input(&call).is_err());
}

#[tokio::test]
async fn cancelled_workers_hold_capacity_and_quarantine_only_their_original_generation() {
    static ENTERED: Semaphore = Semaphore::const_new(0);
    static RELEASED: Mutex<bool> = Mutex::new(false);
    static WAKE: Condvar = Condvar::new();
    fn wait(call: &Call) -> Outcome<Value> {
        ENTERED.add_permits(1);
        let (open, _) = WAKE
            .wait_timeout_while(RELEASED.lock().unwrap(), Duration::from_secs(5), |open| {
                !*open
            })
            .unwrap();
        drop(open);
        if call.input == 0 {
            panic!("after the caller was cancelled");
        }
        Ok(Value::Null)
    }
    let code = Builtin::new(wait);
    let mut tasks = JoinSet::new();
    for index in 0..CONCURRENCY {
        let clone = code.clone();
        tasks.spawn(async move { clone.invoke(&query(json!(index))).await });
    }
    let limit = Duration::from_secs(3);
    timeout(limit, ENTERED.acquire_many(CONCURRENCY as u32))
        .await
        .unwrap()
        .unwrap()
        .forget();
    tasks.shutdown().await;
    let next = code.reenabled();
    for current in [&code, &next] {
        let failure = current.invoke(&query(Value::Null)).await.unwrap_err();
        assert_eq!(failure.code, "busy");
    }
    *RELEASED.lock().unwrap() = true;
    WAKE.notify_all();
    drop(
        timeout(limit, code.slots.acquire_many(CONCURRENCY as u32))
            .await
            .unwrap()
            .unwrap(),
    );
    assert!(code.check("sample.read").is_err());
    next.invoke(&query(Value::Null)).await.unwrap();
}

#[test]
fn dropping_queued_work_prevents_it_from_starting_after_the_deadline() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, rx) = mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            ready.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        started.await.unwrap();
        let code = Builtin::new(inspect);
        let call = query(json!("panic"));
        {
            let mut work = pin!(code.invoke(&call));
            assert!(futures_util::poll!(&mut work).is_pending());
            assert_eq!(code.slots.available_permits(), CONCURRENCY - 1);
        }
        release.send(()).unwrap();
        blocker.await.unwrap();
        tokio::task::spawn_blocking(|| {}).await.unwrap();
        assert_eq!(code.slots.available_permits(), CONCURRENCY);
        code.check(&call.capability).unwrap();
    });
}
