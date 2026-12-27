use super::*;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn missing_node_can_be_repaired_and_retried_in_place() -> anyhow::Result<()> {
    // Never change a process-global PATH or Node selector in the test runner.
    const CHILD: &str = "AGENTDROME_TEST_C05_LOCAL_RUNTIME";
    let Some(real_node) = std::env::var_os(CHILD) else {
        let temp = tempfile::tempdir()?;
        let node = std::env::var_os("AGENTDROME_NODE_BIN").unwrap_or_else(|| "node".into());
        let binary = Command::new(node)
            .args(["-p", "process.execPath"])
            .output()?;
        assert!(binary.status.success());
        let exe = String::from_utf8(binary.stdout)?;
        let output = Command::new(std::env::current_exe()?)
            .args([
                "missing_node_can_be_repaired_and_retried_in_place",
                "--include-ignored",
                "--nocapture",
            ])
            .env(CHILD, exe.trim())
            .env("AGENTDROME_NODE_BIN", temp.path().join("absent-node"))
            .output()?;
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return Ok(());
    };
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    let sample = wait(&core, "sample", "waiting_runtime").await;
    wait(&core, "other", "waiting_runtime").await;
    let epoch = sample["generation"].as_u64().unwrap();
    assert_eq!(sample["last_error"], "cordis_node_missing");
    assert_eq!(sample["attempts"], 0);
    assert_eq!(
        invoke(&core, "sample", json!({})).await.unwrap_err().code,
        "cordis_node_missing"
    );
    assert_eq!(
        core.retry_script("sample", epoch, |_| Ok(())).await?["state"],
        "waiting_runtime"
    );
    let approved: uuid::Uuid = serde_json::from_value(sample["retry_id"].clone())?;
    let stale = core
        .retry_script("sample", epoch, |current| {
            assert_ne!(current, approved);
            Err(Fault::new("conflict", "A newer suspension exists"))
        })
        .await
        .unwrap_err();
    assert_eq!(stale.code, "conflict");
    let target = PathBuf::from(std::env::var_os("AGENTDROME_NODE_BIN").unwrap());
    assert_eq!(target.file_name().unwrap(), "absent-node");
    symlink(real_node, &target)?;
    // Diagnosis never performs the manual retry or activates siblings.
    core.diagnose().await?;
    assert_eq!(status(&core, "sample")["state"], "waiting_runtime");
    let recovered = core.retry_script("sample", epoch, |_| Ok(())).await?;
    assert_eq!(recovered["state"], "ready");
    assert_eq!(invoke(&core, "sample", json!({})).await?["mode"], "service");
    assert_eq!(status(&core, "other")["state"], "waiting_runtime");
    assert_eq!(restarts(&core, "sample"), 1);
    assert_eq!(restarts(&core, "other"), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn cli_does_not_schedule_recovery_or_accept_background_retry() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    assert_eq!(core.script_status()["mode"], "cli");
    let value = invoke(&core, "sample", json!({})).await?;
    assert_eq!(value["mode"], "cli");
    let dir = core.store.home().join("cordis/sample");
    assert_eq!(fs::read_to_string(dir.join("closed"))?, "cli\n");
    assert!(
        invoke(&core, "sample", json!({"crash":true}))
            .await
            .is_err()
    );
    assert!(
        core.retry_script("sample", core.generation().await, |_| Ok(()))
            .await
            .is_err()
    );
    assert!(core.scripts.workers.lock().unwrap().is_empty());
    assert_eq!(core.script_status()["plugins"], json!([]));
    assert_eq!(restarts(&core, "sample"), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn dropping_the_server_handle_retires_scopes_even_while_the_core_is_owned()
-> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    let server = core.start_script_services();
    wait(&core, "sample", "ready").await;
    let closed = core.store.home().join("cordis/sample/closed");
    drop(server);
    timeout(Duration::from_secs(4), async {
        while !closed.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(core.script_status()["mode"], "stopped");
    assert!(invoke(&core, "sample", json!({})).await.is_err());
    assert!(
        core.retry_script("sample", core.generation().await, |_| Ok(()))
            .await
            .is_err()
    );
    Ok(())
}
