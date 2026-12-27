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
