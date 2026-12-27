//! A local protocol peer can produce invalid bytes or fabricated parent data
//! that the real bundled JS runtime deliberately cannot emit.
use super::{
    duplex::{context, query},
    *,
};
use agentdrome_contracts::Phase;
use std::future::{pending, ready};
use tokio::time::Instant;

const PEER: &str = r#"#!/usr/bin/python3 -I
import json, os, sys, time
if sys.argv[1] == '--version':
    print('v24.0.0')
    sys.exit(0)
def read():
    return json.loads(sys.stdin.readline())
def emit(**kwargs):
    print(json.dumps(dict(jsonrpc='2.0', **kwargs)), flush=True)
def callback(n, **params):
    args = dict(parent=p['call_id'], generation=p['generation'], capability='metric.read', input=7)
    args.update(params)
    emit(id=f'cb:{n}', method='call', params=args)
for line in sys.stdin:
    msg = json.loads(line)
    p = msg['params']
    if msg['method'] == 'hello':
        case = p['plugin']
        p.update(node_major=24, cordis='4.3.0')
        if case == 'version': p['protocol'] += 1
        if case == 'features': del p['features']
        if case == 'digest': p['sha256'] = '0'*64
        emit(id=msg['id'],result=p)
    elif msg['method'] == 'mount':
        del p['entry']
        p.update(status='ready', plugin=case, sha256=identity)
        emit(id=msg['id'],result=p)
    elif msg['method'] == 'unmount':
        p.update(status='disposed', plugin=case)
        emit(id=msg['id'],result=p)
    elif msg['method'] == 'invoke':
        with open('invocations','a') as f: f.write('once\n')
        if case == 'parent': callback(1, parent='1028c0ba-b3de-4e2e-8a2f-25a7038cfafa')
        elif case == 'generation': callback(1, generation='8')
        elif case == 'target': callback(1, node='other')
        elif case == 'instance': callback(1, instance='other')
        elif case == 'phase': callback(1, phase='apply')
        elif case == 'unknown': emit(id='cb:1', method='host.emit', params=p)
        elif case == 'wrong-id': emit(id=msg['id']+1, result=7)
        elif case == 'direction': emit(id=1, method='call', params=p)
        elif case == 'mixed': emit(id=msg['id'], result=7, error={})
        elif case == 'repeated':
            callback(1,capability='forbidden')
            read()
            callback(1)
        elif case == 'bad-utf8': sys.stdout.buffer.write(b'\xff\n'); sys.stdout.flush()
        elif case == 'oversize': print('x'*(8*1024*1024),flush=True)
        elif case == 'undeclared':
            for n in range(1,257):
                callback(n,capability='other.read')
                assert read()['error']['data']['code'] == 'forbidden'
            callback(257)
            emit(id=msg['id'],result=read()['error']['data']['code'])
        elif case == 'partial':
            if p['input'].get('retry'):
                emit(id=msg['id'],result=os.getpid())
                continue
            callback(1)
            prefix = sys.stdin.read(1)
            with open('partial','w') as f: f.write(str(os.getpid()))
            until = time.monotonic()+5
            while not os.path.isfile('drain') and time.monotonic() < until:
                time.sleep(0.005)
            answer = json.loads(prefix+sys.stdin.readline())
            assert answer['id']=='cb:1' and len(answer['result']) == 2*1024*1024
            with open('complete','w') as f: f.write('yes')
            notice = read()
            assert notice == dict(jsonrpc='2.0',method='cancel',
                                  params=dict(call_id=p['call_id'],generation=p['generation']))
            emit(id=msg['id'],error=dict(code=-32000,message='Cancelled',data=dict(code='cancelled')))
        elif case == 'queue':
            for n in range(1,65): callback(n)
            answers = [read() for _ in range(48)]
            assert {x['id'] for x in answers} == {f'cb:{n}' for n in range(17,65)}
            assert all(x['error']['data']['code']=='busy' for x in answers)
            emit(id=msg['id'],error=dict(code=-32000,message='secret',data=dict(code='invoke_failed')))
        else: emit(id=msg['id'],result=7)
    if msg['method']=='hello': identity=p['sha256']
"#;

pub(super) fn fixture() -> Fixture {
    let mut f = Fixture::new();
    let node = f.root.path().join("peer");
    fs::write(&node, PEER).unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    f.host.runtime.node = Some(node);
    f
}

#[tokio::test]
async fn a_protocol_or_identity_mismatch_cannot_be_mounted() {
    let f = fixture();
    for id in ["version", "features", "digest"] {
        let plugin = f.plugin(id);
        let failure = f.host.mount(&plugin, scope("one", 7)).await.err().unwrap();
        assert_eq!(failure.code, "cordis_protocol", "{id}");
        assert!(!f.data(id).join("invocations").exists());
    }
}

#[tokio::test]
async fn malformed_frames_foreign_parents_and_routing_overrides_never_reach_the_executor() {
    let f = fixture();
    let call = query("one", json!({}));
    let names = ["metric.read".to_owned()];
    for id in [
        "parent",
        "generation",
        "target",
        "instance",
        "phase",
        "unknown",
        "wrong-id",
        "direction",
        "mixed",
        "repeated",
        "bad-utf8",
        "oversize",
    ] {
        let plugin = f.plugin(id);
        let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
        let failed = service
            .invoke_scoped(context(&plugin, &call, &names), |_| async {
                panic!("unexpected callback")
            })
            .await
            .unwrap_err();
        assert_eq!(failed.code, "cordis_protocol", "{id}");
        assert_eq!(
            fs::read_to_string(f.data(id).join("invocations")).unwrap(),
            "once\n"
        );
    }
}

#[tokio::test]
async fn denied_calls_are_charged_and_full_callback_queues_do_not_block_replies() {
    let f = fixture();
    let call = query("one", json!({}));
    let names = ["metric.read".to_owned()];
    let plugin = f.plugin("undeclared");
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let limit = service
        .invoke_scoped(context(&plugin, &call, &names), |_| async {
            panic!("unexpected callback")
        })
        .await
        .unwrap();
    assert_eq!(limit, "size_limit");
    service.unmount().await.unwrap();

    let plugin = f.plugin("queue");
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let err = service
        .invoke_scoped(context(&plugin, &call, &names), |_| pending())
        .await
        .unwrap_err();
    assert_eq!(err.code, "cordis_invoke_failed");
    assert!(!err.message.contains("secret"));
    service.unmount().await.unwrap();
}

#[tokio::test]
async fn invalid_scoped_metadata_is_rejected_before_sending_any_request() {
    let f = fixture();
    let plugin = f.plugin("metadata");
    let mimicker = f.plugin("different");
    let service = f.host.mount(&plugin, scope("one", 7)).await.unwrap();
    let names = ["metric.read".to_owned()];
    for case in [
        "plugin",
        "generation",
        "instance",
        "app",
        "write",
        "preview",
        "expiry",
        "service",
        "id",
    ] {
        let mut call = query("one", json!({}));
        match case {
            "instance" => call.instance = "other".into(),
            "app" => call.app = "other".into(),
            "write" => call.phase = Phase::Apply,
            "preview" => call.preview = Some(json!({})),
            _ => {}
        }
        let mut request = context(&plugin, &call, &names);
        let private = ["plugin.install".to_owned()];
        match case {
            "plugin" => request.plugin = &mimicker,
            "generation" => request.generation = 9,
            "expiry" => request.deadline = Instant::now(),
            "service" => request.services = &private,
            "id" => request.id = uuid::Uuid::nil(),
            _ => {}
        }
        assert!(
            service
                .invoke_scoped(request, |_| ready(Ok(json!(1))))
                .await
                .is_err(),
            "{case}"
        );
    }
    assert!(!f.data("metadata").join("invocations").exists());
    service.unmount().await.unwrap();
}
