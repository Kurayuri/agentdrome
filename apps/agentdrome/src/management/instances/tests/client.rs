use super::*;
use launch::Binary;
use protocol::Event;
use std::{fs::File, os::unix::process::ExitStatusExt};

// A real child verifies exactly which argv/env/JSON fields it receives.
// Its stdin parser has no command or shell dispatch branch.
const SCRIPT: &str = r#"#!/usr/bin/python3
import json, os, pathlib, sys
cwd = pathlib.Path.cwd()
home = pathlib.Path.home()
args = sys.argv[1:]
assert args[:3] == ['app-server','--listen','stdio://']
assert cwd.name == 'sample' and home.name == 'home'
assert os.getenv('CODEX_HOME') == str(home) and 'AGENTDROME_HOME' not in os.environ
features = {args[i+1]:False for i,arg in enumerate(args) if arg == '--disable'}
assert not features['shell_tool'] and not features['unified_exec'] and not features['hooks']
mode = (home / 'mode').read_text()
def emit(value):
    print(json.dumps(value),flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    method = msg['method']
    if method == 'initialize':
        if mode == 'oversize':
            print('x' * 300000,flush=True)
            break
        result = {'codexHome':str(home)}
    elif method == 'initialized':
        continue
    elif method == 'config/read':
        if mode == 'unsafe':
            features['shell_tool'] = True
        result = {'config':{'features':features, 'mcp_servers':{}, 'sandbox_mode':'read-only',
            'approval_policy':'never', 'web_search':'disabled', 'model':'sample-model'}}
    elif method == 'thread/start':
        assert msg['params']['ephemeral'] and msg['params']['cwd'] == str(cwd)
        assert msg['params']['approvalPolicy'] == 'never'
        assert msg['params']['sandbox'] == 'read-only'
        result = {'thread':{'id':'child', 'ephemeral':True}, 'cwd':str(cwd),
            'sandbox':{'type':'readOnly','networkAccess':False}, 'approvalPolicy':'never',
            'modelProvider':'openai','model':'sample-model'}
    elif method == 'turn/start':
        data = msg['params']
        assert data['input'] == [{'type':'text','text':'!echo inert','text_elements':[]}]
        assert data['threadId'] == 'child' and data['approvalPolicy'] == 'never'
        assert data['sandboxPolicy'] == {'type':'readOnly','networkAccess':False}
        emit({'id':msg['id'],'result':{'turn':{'id':'current','status':'inProgress'}}})
        emit({'method':'item/completed','params':{'threadId':'child','turnId':'current',
            'item':{'type':'agentMessage','text':'synthetic reply'}}})
        continue
    else:
        sys.exit(19)
    emit({'id':msg['id'],'result':result})
if mode == 'stall':
    import time
    time.sleep(30)
"#;

fn prepare(temp: &TempDir, mode: &str) -> (Launch, Instance) {
    let home = directory(temp.path(), "home");
    let project = directory(temp.path(), "sample");
    fs::write(home.join("mode"), mode).unwrap();
    let exe = temp.path().join("client");
    fs::write(&exe, SCRIPT).unwrap();
    fs::set_permissions(&exe, Permissions::from_mode(0o700)).unwrap();
    let launch = Launch {
        binary: Binary::inspect(exe).unwrap(),
        home,
        directory: File::open(&project).unwrap(),
    };
    (launch, instance(&project))
}

#[tokio::test]
async fn interactive_cli_receives_user_code_as_one_text_item() {
    let temp = TempDir::new().unwrap();
    let (launch, item) = prepare(&temp, "normal");
    let mut client = Client::spawn(&launch, &item, None).unwrap();
    client.initialize(&launch.home, &item, None).await.unwrap();
    let pid = client.child.id().unwrap();
    assert_eq!(
        fs::read_link(format!("/proc/{pid}/cwd")).unwrap(),
        item.project.path
    );
    let turn = client.turn("!echo inert").await.unwrap();
    let frame = timeout(Duration::from_secs(2), client.output.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        protocol::project(&frame, &client.thread, &turn),
        Ok(Event::Text("synthetic reply"))
    ));
    assert_eq!(client.close().await.unwrap().code(), Some(0));
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
}

#[tokio::test]
async fn a_background_server_never_opens_a_thread_and_is_reaped_on_timeout() {
    let temp = TempDir::new().unwrap();
    let (launch, mut item) = prepare(&temp, "stall");
    item.settings.mode = Mode::Background;
    let mut client = Client::spawn(&launch, &item, None).unwrap();
    client.initialize(&launch.home, &item, None).await.unwrap();
    assert!(client.thread.is_empty());
    assert!(client.turn("hello").await.is_err());
    assert_eq!(client.close().await.unwrap().signal(), Some(9));
}

#[tokio::test]
async fn incompatible_policy_or_oversized_output_fails_closed() {
    for mode in ["unsafe", "oversize"] {
        let temp = TempDir::new().unwrap();
        let (launch, item) = prepare(&temp, mode);
        let mut client = Client::spawn(&launch, &item, None).unwrap();
        assert!(client.initialize(&launch.home, &item, None).await.is_err());
        assert!(client.thread.is_empty());
        assert!(client.close().await.is_some());
    }
}
