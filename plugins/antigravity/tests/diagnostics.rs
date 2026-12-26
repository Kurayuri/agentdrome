#![cfg(target_os = "linux")]

use agentdrome_agent_adapter::testing::Fixture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, SystemTime},
};

// A concurrent fork can keep the mock executable's writer open until exec,
// even with CLOEXEC. Keep these two fixtures from spawning during that copy.
static PROCESS_FIXTURE: Mutex<()> = Mutex::new(());

fn host(root: &Path) -> Fixture<'_> {
    let fixture = Fixture {
        root,
        exe: env!("CARGO_BIN_EXE_agentdrome-antigravity"),
        app: "agy",
    };
    fixture.install_mock("echo forbidden >> \"$HOME/calls\"; exit 1");
    fixture
}

fn diagnostics(fixture: &Fixture<'_>) -> Value {
    let result = fixture.direct("runtime.diagnostics", "query");
    assert!(!fixture.root.join("calls").exists());
    assert!(!result.to_string().contains("private"));
    assert!(!result.to_string().contains(fixture.root.to_str().unwrap()));
    assert_eq!(result["identity"], "unknown");
    assert_eq!(result["storage"]["keyring"]["legacy"], "uninspected");
    result
}

#[test]
fn empty_metadata_does_not_create_native_homes_and_unsafe_files_are_unknown() {
    let _guard = PROCESS_FIXTURE.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fixture = host(dir.path());
    let root = dir.path().join(".gemini");
    let empty = diagnostics(&fixture);
    assert!(!root.exists());
    assert_eq!(empty["runtime"]["state"], "unavailable");
    assert_eq!(empty["storage"]["files"]["legacy"]["present"], false);
    fs::create_dir_all(root.join("config")).unwrap();
    fs::write(
        root.join("config/config.json"),
        r#"{"userSettings":{"enableAdc":true,"private":"hidden"}}"#,
    )
    .unwrap();
    symlink("private", root.join("jetski-standalone-oauth-token")).unwrap();
    let result = diagnostics(&fixture);
    assert!(result["storage"]["files"]["legacy"]["present"].is_null());
    assert_eq!(result["storage"]["config_adc"], true);
    assert!(
        result["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("file_slot_unknown"))
    );
    fs::write(root.join("config/config.json"), "invalid-private-data").unwrap();
    assert_eq!(diagnostics(&fixture)["storage"]["config_adc"], Value::Null);
}

fn install(root: &Path, version: &str) -> PathBuf {
    let folder = root.join(".antigravity-hub-server/bin").join(version);
    fs::create_dir_all(&folder).unwrap();
    let program = folder.join("language_server");
    fs::copy("/bin/sh", &program).unwrap();
    program
}

#[test]
fn installed_and_running_versions_and_changes_after_start_are_independent() {
    let _guard = PROCESS_FIXTURE.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let fixture = host(dir.path());
    let older = install(dir.path(), "1.2.3");
    install(dir.path(), "1.2.10");
    let discovery = dir.path().join(".gemini/antigravity/daemon");
    fs::create_dir_all(&discovery).unwrap();
    let mut child = Command::new(older)
        .args([
            "-c",
            "read hold",
            "mock",
            "--workspace_id=agy-hub-ssh",
            "--subclient_type=hub",
            "--persistent_mode",
            "--app_data_dir=antigravity",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let hash = format!("{:x}", Sha256::digest("agy-hub-ssh"));
    let file = discovery.join(format!("ls_{}.json", &hash[..16]));
    fs::write(
        &file,
        json!({"pid":child.id(),"httpPort":1,"csrfToken":"private-credential",
        "lsVersion":"1.2.4"})
        .to_string(),
    )
    .unwrap();
    let root = dir.path().join(".gemini");
    let token = root.join("jetski-standalone-oauth-token");
    fs::write(&token, "private-file").unwrap();
    fs::write(root.join("antigravity-unified-session"), "").unwrap();
    let later = SystemTime::now() + Duration::from_secs(10);
    fs::File::open(&token).unwrap().set_modified(later).unwrap();
    let report = diagnostics(&fixture);
    assert_eq!(report["runtime"]["state"], "running");
    assert_eq!(report["runtime"]["installed_version"], "1.2.10");
    assert_eq!(report["runtime"]["running_version"], "1.2.3");
    assert_eq!(report["runtime"]["reported_version"], "1.2.4");
    assert_eq!(report["storage"]["file_slot"], "unified");
    assert_eq!(
        report["storage"]["files"]["legacy"]["changed_after_start"],
        true
    );
    assert_eq!(report["status"], "drift");
    for reason in [
        "inactive_file_slot_only",
        "selected_install_differs",
        "reported_version_differs",
        "storage_changed_after_start",
    ] {
        assert!(
            report["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!(reason))
        );
    }
    assert_eq!(fs::read_to_string(&token).unwrap(), "private-file");
    assert!(child.try_wait().unwrap().is_none());
    drop(child.stdin.take());
    child.wait().unwrap();
    let stopped = diagnostics(&fixture);
    assert_eq!(stopped["runtime"]["state"], "stopped");
    assert!(
        stopped["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("stale_discovery"))
    );
}
