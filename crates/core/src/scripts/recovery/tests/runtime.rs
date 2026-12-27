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
    allow_other(&core, true).await?;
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
    // Restoring one component must not silently restore a required provider.
    // Even a local cache hit in the dependent handler requires a live scope.
    let marker = core.store.home().join("cordis/sample/dependent");
    let local = Invoke::new("sample.dependent", json!({"local":true}));
    let mounted = |cap: &str| {
        core.scripts
            .acknowledged(&local)
            .unwrap()
            .get("sample")
            .is_some_and(|available| available.iter().any(|id| id == cap))
    };
    assert!(mounted("sample.read"));
    assert!(
        !mounted("sample.dependent"),
        "worker retained a missing proxy"
    );
    let blocked = core.invoke(local.clone(), Origin::Local).await;
    assert!(
        blocked.is_err() && !marker.exists(),
        "dependent ran without other"
    );
    for cap in ["sample.dependent", "other.private"] {
        let state = resolution(&core, cap).await?;
        assert_eq!(state["dependencies"]["status"], "waiting");
        assert_eq!(state["state"]["availability"], "waiting");
        let chain = state["dependencies"]["chain"].as_array().unwrap();
        assert_eq!(chain[0]["capability"], cap);
        assert_eq!(chain.last().unwrap()["capability"], "other.private");
    }
    assert_eq!(status(&core, "other")["state"], "waiting_runtime");
    assert_eq!(
        core.retry_script("other", epoch, |_| Ok(())).await?["state"],
        "ready"
    );
    // No call or registry change prompts the consumer to re-mount.
    timeout(Duration::from_secs(4), async {
        while !mounted("sample.dependent") {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    for cap in ["sample.dependent", "other.private"] {
        let state = resolution(&core, cap).await?;
        assert_eq!(state["dependencies"]["status"], "ready");
        assert_eq!(state["state"]["availability"], "ready");
    }
    assert_eq!(core.invoke(local, Origin::Local).await?.result, "local");
    assert_eq!(fs::read_to_string(marker)?, "called\n");
    let mut fresh = Invoke::new("sample.dependent", json!({})).app("docs");
    fresh.instance = "second".into();
    assert_eq!(core.invoke(fresh, Origin::Local).await?.result, "granted");
    server.shutdown().await?;
    Ok(())
}

async fn resolution(core: &Core, name: &str) -> Outcome<Value> {
    core.explain_resolution(json!({"capability":name,"app":"","version":1}))
        .await
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn cli_scopes_one_required_provider_to_the_call_and_releases_it() -> anyhow::Result<()> {
    let (_root, core) = fixture().await?;
    allow_other(&core, true).await?;
    let dir = core.store.home().join("cordis/other");
    let query = Invoke::new("sample.dependent", json!({}));
    assert_eq!(core.invoke(query, Origin::Cli).await?.result, "granted");
    assert_eq!(fs::read_to_string(dir.join("mounts"))?.lines().count(), 1);
    assert_eq!(fs::read_to_string(dir.join("closed"))?, "cli\n");
    assert_eq!(core.script_status()["plugins"], json!([]));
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
