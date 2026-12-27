mod runtime;
mod service;

use super::*;
use crate::{Grants, Origin, PackageChange, Store, package::PackageCandidate};
use agentdrome_contracts::{Capability, Effect, Invoke, Manifest};
use sha2::{Digest, Sha256};
use std::{fs, process::Command};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

#[test]
fn backoff_counts_short_lived_workers_and_only_resets_after_a_healthy_minute() {
    let mut recovery = Recovery::default();
    let mut now = Instant::now();
    assert!(!recovery.ready(1, now));
    for i in 0..3 {
        recovery.fail(1, "private", now);
        assert!(recovery.admit().is_err());
        let next = now + Duration::from_secs(1 << i);
        assert!(!recovery.begin(2, false, next - Duration::from_nanos(1)));
        assert!(recovery.begin(2, false, next));
        assert!(recovery.admit().is_err());
        assert!(recovery.ready(2, next));
        now = next + Duration::from_secs(59);
        recovery.tick(now);
        assert_eq!(recovery.attempts, i + 1);
    }
    recovery.fail(2, "private", now);
    let status = recovery.status("probe", 0, now);
    assert_eq!(status["state"], "paused");
    assert!(!status.to_string().contains("private"));
    recovery.waiting(3, None);
    assert!(!recovery.begin(3, false, now + Duration::from_secs(3600)));
    assert!(recovery.begin(3, true, now));
    assert!(recovery.ready(3, now));
    recovery.fail(3, "cordis_timeout", now);
    now += Duration::from_secs(1);
    assert!(recovery.begin(3, false, now));
    assert!(recovery.ready(3, now));
    recovery.tick(now + Duration::from_secs(60));
    assert_eq!(recovery.attempts, 0);
    assert!(recovery.error.is_none());
}

#[test]
fn missing_dependencies_never_spend_the_automatic_restart_budget() {
    for code in [
        "cordis_runtime_invalid",
        "cordis_node_missing",
        "cordis_node_version",
    ] {
        let now = Instant::now();
        let mut recovery = Recovery::default();
        recovery.fail(1, code, now);
        assert!(!recovery.tick(now + Duration::from_secs(600)));
        assert_eq!(recovery.admit().unwrap_err().code, code);
        assert_eq!(recovery.status("x", 0, now)["state"], "waiting_runtime");
        assert!(recovery.begin(1, true, now));
        assert!(recovery.ready(1, now));
        assert_eq!(recovery.attempts, 0);
    }
}

const SCRIPT: &str = r#"
import { appendFileSync as mark, closeSync, existsSync } from 'node:fs'
export function apply(ctx) {
  const { generation, mode, instance } = ctx.ad
  mark('mounts', JSON.stringify({ generation, mode, pid:process.pid, instance }) + '\n')
  if (existsSync('reject')) throw new Error('private-test')
  if (existsSync('stall')) return new Promise(() => setInterval(() => {}, 1000))
  ctx.effect(() => () => { mark('closed', mode + '\n') })
  EXTRA
  ctx.ad.handle('PLUGIN.read', input => {
    mark('calls', 'called\n')
    if (input.crash) process.kill(process.pid, 'SIGKILL')
    if (input.pipe) closeSync(1)
    if (input.stuck) { for (;;) {} }
    return { pid: process.pid, mode, generation, instance }
  })
}
"#;

fn candidate() -> Outcome<PackageChange> {
    let mut files = BTreeMap::new();
    let mut components = vec![];
    let mut resources = vec![];
    for id in ["sample", "other"] {
        let manifest = Manifest::new(id, id, "")
            .version("1.0.0")
            .capability(Capability::new(format!("{id}.read"), "Read", Effect::Read));
        let (manifest, extra) = if id == "sample" {
            (
                manifest.requires("other.private").capability(
                    Capability::new("sample.dependent", "Read", Effect::Read)
                        .inject("other.private"),
                ),
                r#"ctx.ad.on?.('service.ready', () => mark('changes', 'notice\n'))
                ctx.ad.handle('sample.dependent', (input, req) => {
                    if (input.local) {
                      mark('dependent', 'called\n')
                      return 'local'
                    }
                    return req.services['other.private'].call({})
                }, {inject:['other.private']})"#,
            )
        } else {
            (
                manifest.capability(
                    Capability::new("other.private", "Private", Effect::Read)
                        .visibility(agentdrome_contracts::Visibility::Private),
                ),
                "ctx.ad.handle('other.private', () => 'granted')",
            )
        };
        let script = SCRIPT
            .replace("PLUGIN", id)
            .replace("EXTRA", extra)
            .into_bytes();
        let path = format!("scripts/{id}.mjs");
        resources.push(json!({"path":path,"sha256":hex::encode(Sha256::digest(&script))}));
        components.push(json!({"runtime":"cordis","entry":path,"manifest":manifest}));
        files.insert(path, script);
    }
    let manifest = json!({"format":1,"id":"suite","version":"1.0.0","minimum_host":"0.2.1",
        "components":components,"resources":resources});
    files.insert(
        "manifest.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    Ok(PackageChange::Install(Arc::new(
        PackageCandidate::from_files(files)?,
    )))
}

async fn manage(core: &Core, action: &str, id: &str) -> Outcome<()> {
    let preview = core
        .invoke(Invoke::new(action, json!({"id":id})), Origin::Cli)
        .await?;
    core.confirm(&preview.operation_id.unwrap(), Origin::Cli)
        .await?;
    Ok(())
}

async fn allow_other(core: &Core, allowed: bool) -> Outcome<()> {
    let allow = if allowed {
        vec!["other.private"]
    } else {
        vec![]
    };
    let req = Invoke::new("plugin.authorize", json!({"id":"sample","allow":allow}));
    let op = core.invoke(req, Origin::Cli).await?.operation_id.unwrap();
    core.confirm(&op, Origin::Cli).await?;
    Ok(())
}

async fn fixture() -> anyhow::Result<(TempDir, Arc<Core>)> {
    let root = tempfile::tempdir()?;
    let store = Store::open(&root.path().join("home"))?;
    let node = store.identity(None, Some("fixture"))?;
    let mut runtime = CordisSupervisor::for_home(store.home())?;
    let resources = root.path().join("runtime/cordis");
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cordis.py");
    assert!(
        Command::new("python3")
            .arg("-B")
            .arg(tool)
            .args(["build", "--output"])
            .arg(&resources)
            .output()?
            .status
            .success()
    );
    runtime.resources_for_test(resources);
    let core = Core::open(store, node, vec![], Grants::default()).await?;
    core.scripts.test_runtime(runtime);
    let change = candidate()?;
    let preview = core.preview_package(change.clone()).await?;
    core.apply_package(change, &preview, || Ok(())).await?;
    for id in ["sample", "other"] {
        manage(&core, "plugin.enable", id).await?;
    }
    Ok((root, core))
}

fn status(core: &Core, id: &str) -> Value {
    core.script_status()["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["plugin"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

async fn wait(core: &Core, id: &str, state: &str) -> Value {
    timeout(Duration::from_secs(12), async {
        loop {
            let row = status(core, id);
            if row["state"] == state {
                break row;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {id} {state}, saw {}", core.script_status()))
}

async fn invoke(core: &Core, id: &str, input: Value) -> Outcome<Value> {
    Ok(core
        .invoke(Invoke::new(format!("{id}.read"), input), Origin::Local)
        .await?
        .result)
}

fn restarts(core: &Core, id: &str) -> u64 {
    core.runtime_metrics()["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["plugin"] == id)
        .and_then(|p| p["restarts"].as_u64())
        .unwrap_or(0)
}
