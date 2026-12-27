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

async fn running(home: &Path, body: &str) -> (Session, PathBuf) {
    let session = launch(
        home,
        &format!(
            r#"printf '{{"jsonrpc":"2.0","method":"host.emit","params":%d}}\n' "$$"
{body}"#
        ),
    )
    .await;
    let Event::Emit(session, pid) = session.next().await.unwrap() else {
        panic!()
    };
    let proc = Path::new("/proc").join(pid.as_u64().unwrap().to_string());
    assert!(proc.exists());
    (session, proc)
}

async fn reaped(proc: &Path) {
    timeout(Duration::from_secs(3), async {
        while proc.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("invocation left an unreaped child");
}

#[tokio::test]
async fn cancelling_a_pending_read_terminates_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let (session, proc) = running(dir.path(), "exec sleep 30").await;
    assert!(
        timeout(Duration::from_millis(10), session.next())
            .await
            .is_err()
    );
    reaped(&proc).await;
}

#[tokio::test]
async fn cancellation_after_stdin_eof_still_reaps_the_pending_final_wait() {
    let dir = tempfile::tempdir().unwrap();
    let (session, proc) = running(
        dir.path(),
        r#"
        echo '{"jsonrpc":"2.0","id":1,"result":{}}'
        if read -r line; then exit 2; fi
        echo closed > "$AGENTDROME_HOME/eof"
        exec sleep 30
    "#,
    )
    .await;
    let mut wait = Box::pin(session.next());
    let eof = dir.path().join("eof");
    tokio::select! {
        _ = &mut wait => panic!("child exited before cancellation"),
        _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("stdin was not closed"),
        _ = async {
            while !eof.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    drop(wait);
    reaped(&proc).await;
    assert_eq!(
        fs::read_to_string(dir.path().join("runs")).unwrap(),
        "run\n"
    );
}

#[tokio::test]
async fn rejecting_a_protocol_error_closes_the_worker_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (session, proc) = running(dir.path(), "echo invalid\nexec sleep 30").await;
    let Err(error) = session.next().await else {
        panic!("accepted invalid frame")
    };
    assert_eq!(error.code, "plugin_protocol");
    reaped(&proc).await;
    assert_eq!(
        fs::read_to_string(dir.path().join("runs")).unwrap(),
        "run\n"
    );
}

#[tokio::test]
async fn a_session_can_be_dropped_outside_the_runtime_that_launched_it() {
    let dir = tempfile::tempdir().unwrap();
    let (session, proc) = running(dir.path(), "exec sleep 30").await;
    std::thread::spawn(move || drop(session)).join().unwrap();
    reaped(&proc).await;
}

#[tokio::test]
async fn collecting_the_exit_status_disarms_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let exe = script(dir.path(), "exit 26");
    let mut process = Process::spawn(&exe, dir.path(), "example", &[]).unwrap();
    process.send(json!({})).await.unwrap();
    let status = process.child.wait().await.unwrap();
    assert_eq!(status.code(), Some(26));
    assert!(process.child.process.is_none());
}
