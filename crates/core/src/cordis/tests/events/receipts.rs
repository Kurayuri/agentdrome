//! Local pipe peer for malformed replies and delayed writes. No Node needed.
use super::*;
use std::pin::pin;

const PEER: &str = r#"#!/usr/bin/python3 -I
import json, os, sys, time, uuid
if sys.argv[1:] == ['--version']:
    print('v24.0.0')
    sys.exit(0)
def emit(**fields):
    print(json.dumps(dict(jsonrpc='2.0', **fields)), flush=True)
previous = 0
for line in sys.stdin:
    frame = json.loads(line)
    assert frame['id'] > previous
    previous = frame['id']
    method, p = frame['method'], frame['params']
    if method == 'hello':
        assert p['features'] == ['call','cancel','events'] and p['mode'] == 'service'
        case, digest = p['plugin'], p['sha256']
        p.update(node_major=24,cordis='4.3.0')
        if case == 'handshake': p['features'].pop()
    elif method == 'mount':
        for field in ['entry','services','inject']: p.pop(field)
        p.update(plugin=case, status='ready', sha256=digest, ready=['sample.read'])
    elif method == 'unmount':
        p.update(plugin=case, status='disposed')
    else:
        assert len(line.encode()) <= 65536
        ident = uuid.UUID(p['subscription'])
        assert str(ident) == p['subscription'] and ident.version == 4
        fields = {'app','instance','generation','revision','subscription'}
        assert (p['app'],p['instance'],p['generation'],p['revision']) == ('sample','one','7','1')
        if method == 'subscribe':
            assert set(p) == fields | {'topics'} and p['topics'] == ['service.ready','ledger.updated']
            p.update(plugin=case,status='subscribed')
            if case == 'wrong-topics': p['topics'].reverse()
            if case == 'wrong-revision': p['revision'] = '0'
            if case == 'backpressure':
                emit(id=frame['id'],result=p)
                prefix = sys.stdin.read(1)
                open('blocked','w').close()
                while not os.path.exists('release'): time.sleep(0.005)
                invoke = json.loads(prefix + sys.stdin.readline())
                assert invoke['method'] == 'invoke'
                previous = invoke['id']
                emit(id=invoke['id'],result=7)
                continue
        elif method == 'event':
            open('delivered','w').close()
            assert set(p) == fields | {'sequence','type'}
            assert p['sequence'] == '1' and p['type'] == 'service.ready'
            if case == 'reverse':
                emit(id='cb:1',method='call',params=dict(parent=p['subscription'],
                     generation='7',capability='metric.read',input={}))
                continue
            p.update(plugin=case, status='handled')
            if case == 'wrong-subscription': p['subscription'] = str(uuid.uuid4())
            if case == 'wrong-target': p['instance'] = 'elsewhere'
            if case == 'wrong-owner': p['plugin'] = 'other'
            if case == 'wrong-type': p['type'] = 'ledger.updated'
            if case == 'wrong-sequence': p['sequence'] = 1
            if case == 'extra': p['payload'] = 'private'
            if case == 'oversized': sys.stdout.write(' ' * 65536)
        elif method == 'unsubscribe':
            assert set(p) == fields
            p.update(plugin=case,status='unsubscribed')
            if case == 'wrong-close': p['generation'] = '8'
    emit(id=frame['id'],result=p)
"#;

fn peer() -> Fixture {
    let mut f = Fixture::new();
    let path = f.root.path().join("event-peer");
    crate::process::fixture::executable(&path, PEER).unwrap();
    f.host.runtime.node = Some(path);
    f
}

#[tokio::test]
async fn extension_and_all_receipts_must_match_the_exact_subscription() -> anyhow::Result<()> {
    let f = peer();
    for id in [
        "handshake",
        "wrong-topics",
        "wrong-revision",
        "wrong-subscription",
        "wrong-target",
        "wrong-owner",
        "wrong-type",
        "wrong-sequence",
        "extra",
        "oversized",
        "reverse",
        "wrong-close",
    ] {
        let service = f
            .host
            .mount_with_events(&f.plugin(id), scope("one", 7), activation(1))
            .await;
        if id == "handshake" {
            assert!(service.is_err());
            continue;
        }
        let service = service?;
        let sub = service.subscribe(1, BOTH).await;
        if matches!(id, "wrong-topics" | "wrong-revision") {
            assert!(sub.is_err());
        } else {
            let sub = sub?;
            let error = if id == "wrong-close" {
                sub.unsubscribe().await.unwrap_err()
            } else {
                sub.event(ServiceReady, 1).await.unwrap_err()
            };
            assert!(!error.message.contains("private"));
            assert!(!sub.active(), "{id}");
        }
        assert!(service.ready().is_err(), "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn a_hint_queued_behind_an_invocation_is_rechecked_at_the_write_boundary()
-> anyhow::Result<()> {
    let f = peer();
    let service = mount(&f, &f.plugin("backpressure"), "one").await;
    let data = f.data("backpressure");
    let permitted = Arc::new(AtomicBool::new(true));
    let current = permitted.clone();
    let sub = service
        .subscribe_checked(
            1,
            BOTH,
            Arc::new(move || {
                if !current.load(Ordering::Acquire) {
                    return Err(Fault::new("private", "private"));
                }
                Ok(())
            }),
        )
        .await?;
    let mut invoke = pin!(service.invoke("sample.read", json!("x".repeat(2 * 1024 * 1024))));
    assert!(futures_util::poll!(&mut invoke).is_pending());
    wait_for(&data.join("blocked")).await;
    let mut event = pin!(sub.event(ServiceReady, 1));
    assert!(futures_util::poll!(&mut event).is_pending());
    permitted.store(false, Ordering::Release);
    fs::write(data.join("release"), "")?;
    assert_eq!(invoke.await?, 7);
    assert_eq!(event.await.unwrap_err().code, "forbidden");
    sub.unsubscribe().await?;
    service.unmount().await?;
    assert!(!data.join("delivered").exists());
    Ok(())
}
