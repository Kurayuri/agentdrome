use super::*;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, pin::pin};

fn script(home: &Path, body: &str) -> PathBuf {
    let path = home.join("program");
    fs::write(
        &path,
        format!("#!/bin/sh\necho run >> \"$AGENTDROME_HOME/runs\"\nread -r frame\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[tokio::test]
async fn discovery_waits_for_inherited_writer_then_starts_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let manifest = Manifest::new("example", "Example", "");
    let reply = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    let exe = script(home, &format!("printf '%s\\n' '{reply}'"));
    // Stretch the inherited-fd window deterministically. The child holds a
    // writable descriptor but blocks on its stdin without modifying the file.
    let writer = fs::File::options().write(true).open(&exe).unwrap();
    let mut holder = std::process::Command::new("/bin/sh")
        .args(["-c", "read -r line || :"])
        .stdin(Stdio::piped())
        .stdout(writer)
        .spawn()
        .unwrap();
    let mut discovery = pin!(describe(&exe, home));
    assert!(futures_util::poll!(&mut discovery).is_pending());
    assert!(!home.join("runs").exists());
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    assert_eq!(discovery.await.unwrap().id, "example");
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "run\n");
}

#[tokio::test]
async fn persistent_writer_fails_closed_without_executing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let exe = script(home, "exit 0");
    let _writer = fs::File::options().write(true).open(&exe).unwrap();
    let fault = timeout(Duration::from_secs(1), describe(&exe, home))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(fault.code, "plugin_unavailable");
    assert!(Process::spawn(&exe, home, "example", &[]).is_err());
    assert!(!home.join("runs").exists());
}

#[tokio::test]
async fn other_errors_and_program_failures_are_never_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let missing = home.join("missing");
    let mut discovery = pin!(describe(&missing, home));
    let std::task::Poll::Ready(Err(fault)) = futures_util::poll!(&mut discovery) else {
        panic!("missing program must fail without waiting")
    };
    assert_eq!(fault.code, "plugin_unavailable");
    let exe = script(home, "exit 26");
    assert_eq!(
        describe(&exe, home).await.unwrap_err().code,
        "plugin_protocol"
    );
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "run\n");
}

async fn launch(home: &Path, body: &str) -> Session {
    use crate::backend::{Backend, Launch};
    let exe = script(home, body);
    let call = serde_json::from_value(json!({
        "node":"local", "app":"demo", "instance":"one", "capability":"fixture.read",
        "phase":"query", "input":{}
    }))
    .unwrap();
    Backend::ProcessV1(&exe)
        .invoke(Launch {
            home,
            plugin: "example",
            extra_env: &[],
            call: &call,
            resolved: json!({}),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn events_keep_the_session_alive_until_the_final_frame() {
    let dir = tempfile::tempdir().unwrap();
    let session = launch(
        dir.path(),
        r#"
        echo '{"jsonrpc":"2.0","method":"host.emit","params":{"chunk":2}}'
        echo '{"jsonrpc":"2.0","method":"host.call_many","params":{"capability":"fixture.refresh","inputs":[1,2],"timeout_s":2},"id":"b"}'
        read -r reply
        printf '{"jsonrpc":"2.0","id":1,"result":%s}\n' "$reply"
    "#,
    )
    .await;
    let Event::Emit(session, chunk) = session.next().await.unwrap() else {
        panic!()
    };
    assert_eq!(chunk, json!({"chunk":2}));
    let Event::Request {
        mut next,
        batch,
        params,
        id,
    } = session.next().await.unwrap()
    else {
        panic!()
    };
    assert!(batch);
    assert_eq!(
        params,
        json!({"capability":"fixture.refresh","inputs":[1,2],"timeout_s":2})
    );
    next.respond(id, Ok(json!([3, 4]))).await.unwrap();
    let Event::Complete(result) = next.next().await.unwrap() else {
        panic!()
    };
    assert_eq!(result, json!({"jsonrpc":"2.0","id":"b","result":[3,4]}));
}

#[tokio::test]
async fn cancelling_a_pending_read_terminates_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let session = launch(
        dir.path(),
        r#"
        printf '{"jsonrpc":"2.0","method":"host.emit","params":%d}\n' "$$"
        exec sleep 30
    "#,
    )
    .await;
    let Event::Emit(session, pid) = session.next().await.unwrap() else {
        panic!()
    };
    let proc = Path::new("/proc").join(pid.as_u64().unwrap().to_string());
    assert!(proc.exists());
    assert!(
        timeout(Duration::from_millis(10), session.next())
            .await
            .is_err()
    );
    timeout(Duration::from_secs(3), async {
        while proc.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out invocation left a child running");
}
