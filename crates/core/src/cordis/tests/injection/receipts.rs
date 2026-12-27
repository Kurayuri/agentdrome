//! A synthetic transport peer can misreport a receipt or withhold a frame.
//! It cannot grant itself an extra capability or revive a withdrawn proxy.
use super::*;

const PEER: &str = r#"#!/usr/bin/python3 -I
import json, os, sys, time
if sys.argv[1:] == ['--version']:
    print('v24.0.0')
    sys.exit(0)
def emit(**fields):
    print(json.dumps(dict(jsonrpc='2.0', **fields)), flush=True)
for line in sys.stdin:
    frame = json.loads(line)
    method, p = frame['method'], frame['params']
    if method == 'hello':
        case, digest = p['plugin'], p['sha256']
        p.update(node_major=24, cordis='4.3.0')
    elif method in ('mount', 'reconcile'):
        assert len(line.encode()) <= 65536
        mount = method == 'mount'
        if mount:
            p.pop('entry')
            p.pop('inject')
            p['sha256'] = digest
        ready = ['sample.help']
        if 'metric.read' in p.pop('services'): ready.insert(0,'sample.read')
        p.update(plugin=case, status='ready', ready=ready)
        if mount == case.startswith('mount'):
            if case.endswith('wrong'): p['ready'].append('sample.read')
            if case.endswith('order'): p['ready'].reverse()
            if case.endswith('revision'): p['revision'] = '0'
            if case.endswith('extra'): p['extra'] = True
            if case.endswith('padded'): sys.stdout.write(' ' * 65536)
        if not mount and case == 'hold' and p['instance'] == 'one':
            open('busy','w').close()
            while not os.path.exists('release'): time.sleep(0.005)
        if not mount and case == 'late' and p['revision'] == '3':
            emit(id='cb:1',method='call',params=dict(parent=old['call_id'],
                 generation=old['generation'],capability='metric.read',input={}))
            reply = json.loads(sys.stdin.readline())
            emit(id=original,result=reply['error']['data']['code'])
    elif method == 'unmount':
        p.update(plugin=case,status='disposed')
    elif method == 'invoke':
        if case == 'partial':
            emit(id='cb:1',method='call',params=dict(parent=p['call_id'],
                 generation=p['generation'],capability='metric.read',input={}))
            assert sys.stdin.read(1) == '{'
            with open('pid','w') as f: f.write(str(os.getpid()))
            open('busy','w').close()
            while not os.path.exists('release'): time.sleep(0.005)
            if sys.stdin.readline().endswith('\n'): open('complete','w').close()
            sys.exit(1)
        if case == 'late':
            old, original = p, frame['id']
            open('busy','w').close()
            continue
        p = p['revision']
    emit(id=frame['id'],result=p)
"#;

fn peer() -> Fixture {
    let mut f = Fixture::new();
    let node = f.root.path().join("activation-peer");
    crate::process::fixture::executable(&node, PEER).unwrap();
    f.host.runtime.node = Some(node);
    f
}

async fn wait_for(file: &Path) {
    timeout(Duration::from_secs(3), async {
        while !file.exists() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn withdrawal_interrupts_a_partial_write_even_if_the_caller_is_no_longer_polled() {
    let f = peer();
    let p = f.plugin("partial");
    let s = f
        .host
        .mount_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let data = f.data(&p.id);
    let call = query("one", json!({}));
    let services = grants();
    let mut paused = std::pin::pin!(s.invoke_scoped(context(&p, &call, &services), |_| {
        ready(Ok(Value::String("x".repeat(2 * 1024 * 1024))))
    }));
    let busy = data.join("busy");
    tokio::select! {
        result = &mut paused => panic!("unexpected reply {result:?}"),
        _ = wait_for(&busy) => {}
    }
    let pid: u32 = fs::read_to_string(data.join("pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        timeout(Duration::from_secs(2), s.reconcile(2, vec![]))
            .await
            .unwrap()
            .is_err()
    );
    fs::write(data.join("release"), []).unwrap();
    reaped(&json!({"pid":pid})).await;
    assert!(!data.join("complete").exists());
    assert_eq!(paused.await.unwrap_err().code, "forbidden");
}

#[tokio::test]
async fn both_receipts_require_exact_revision_order_subset_and_bounded_bytes() {
    let f = peer();
    for kind in ["wrong", "order", "revision", "extra", "padded"] {
        let p = f.plugin(&format!("mount-{kind}"));
        let fail = f
            .host
            .mount_with_services(&p, address(), plan(1, grants()))
            .await
            .err()
            .unwrap();
        assert_eq!(fail.code, "cordis_protocol", "mount {kind}");
        let p = f.plugin(&format!("reconcile-{kind}"));
        let s = f
            .host
            .mount_with_services(&p, address(), plan(1, vec![]))
            .await
            .unwrap();
        let fail = s.reconcile(2, grants()).await.unwrap_err();
        assert_eq!(fail.code, "cordis_protocol", "reconcile {kind}");
        assert!(s.ready().is_err());
        assert!(s.invoke("sample.help", json!({})).await.is_err());
    }
}

#[tokio::test]
async fn an_oversized_mount_is_rejected_before_dispatch_without_retiring_a_sibling() {
    let f = peer();
    let p = f.plugin("sized");
    let s = f
        .host
        .mount_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let mut other = scope("two", 7);
    other.capabilities.push("sample.help".into());
    let names: Vec<_> = (0..256).map(|n| format!("service.{n:088}")).collect();
    let mut large = plan(1, names.clone());
    for required in large.inject.values_mut() {
        *required = names.clone();
    }
    let fail = f
        .host
        .mount_with_services(&p, other, large)
        .await
        .err()
        .unwrap();
    assert_eq!(fail.code, "size_limit");
    assert_eq!(s.invoke("sample.help", json!({})).await.unwrap(), "1");
    s.unmount().await.unwrap();
}

#[tokio::test]
async fn previously_unused_proxy_cannot_reference_a_replacement_with_the_same_name() {
    let f = peer();
    let p = f.plugin("late");
    let s = f
        .host
        .mount_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let mut help = query("one", json!({}));
    help.capability = "sample.help".into();
    let services = grants();
    let old = s.invoke_scoped(context(&p, &help, &services), |_| async {
        panic!("old proxy reached host")
    });
    let replace = async {
        wait_for(&f.data(&p.id).join("busy")).await;
        s.reconcile(2, vec![]).await.unwrap();
        s.reconcile(3, grants()).await.unwrap();
    };
    let (out, ()) = tokio::join!(old, replace);
    assert_eq!(out.unwrap(), "forbidden");
    s.unmount().await.unwrap();
}

#[tokio::test]
async fn a_pending_change_blocks_admission_and_serializes_other_changes_with_unmount() {
    let f = peer();
    let p = f.plugin("hold");
    let s = f
        .host
        .mount_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let mut second = address();
    second.instance = "two".into();
    let other = f
        .host
        .mount_with_services(&p, second, plan(1, grants()))
        .await
        .unwrap();
    let data = f.data(&p.id);
    let held = s.reconcile(2, vec![]);
    let race = async {
        wait_for(&data.join("busy")).await;
        assert_eq!(s.ready().unwrap_err().code, "cordis_busy");
        assert_eq!(
            s.invoke("sample.help", json!({})).await.unwrap_err().code,
            "cordis_busy"
        );
        let mut first = std::pin::pin!(other.reconcile(3, vec![]));
        let mut later = std::pin::pin!(other.reconcile(4, grants()));
        let mut dispose = std::pin::pin!(s.unmount());
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut later).is_pending());
        assert!(futures_util::poll!(&mut dispose).is_pending());
        assert_eq!(s.ready().unwrap_err().code, "cordis_stale_generation");
        fs::write(data.join("release"), []).unwrap();
        let (withdrawn, stale, disposed) = tokio::join!(first, later, dispose);
        assert_eq!(withdrawn.unwrap(), ["sample.help"]);
        assert_eq!(stale.unwrap_err().code, "cordis_stale_generation");
        disposed.unwrap();
    };
    let (result, ()) = tokio::join!(held, race);
    assert_eq!(result.unwrap_err().code, "cordis_stale_generation");
    assert_eq!(other.invoke("sample.help", json!({})).await.unwrap(), "3");
    other.reconcile(4, grants()).await.unwrap();
    assert_eq!(other.invoke("sample.help", json!({})).await.unwrap(), "4");
    other.unmount().await.unwrap();
}
