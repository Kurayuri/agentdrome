//! Linux process tests use only temporary homes and a synthetic ESM component.
mod disposal;
mod duplex;
mod partial;
mod peer;
mod sdk;

use super::*;
use ring::digest::{SHA256, digest};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    time::Duration,
};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

const SCRIPT: &str = r#"
import { appendFileSync } from 'node:fs'
let moduleCalls = 0
export function apply(ctx) {
  const { plugin, app, instance, generation, mode } = ctx.ad
  let calls = 0
  ctx.effect(() => {
    appendFileSync('events', 'open ' + instance + ' ' + generation + '\n')
    return async () => {
      if (instance === 'stuck') await new Promise(() => setInterval(() => {}, 1000))
      await Promise.resolve()
      appendFileSync('events', 'close ' + instance + ' ' + generation + '\n')
    }
  })
  ctx.ad.handle('sample.read', async (input, call) => {
    if (input.fail) throw new Error('private failure')
    if (input.large) return 'x'.repeat(8 * 1024 * 1024)
    if (input.exit) {
      appendFileSync('attempts', 'once\n')
      process.exit(7)
    }
    if (input.wait) await new Promise(resolve => setTimeout(resolve, 60000))
    return { input, plugin, app, instance, generation, mode, moduleCalls: ++moduleCalls,
      calls: ++calls, capability: call.capability, cwd: process.cwd(), env: process.env,
      entry: import.meta.filename, pid: process.pid, node: process.version }
  })
}
"#;

struct Fixture {
    root: TempDir,
    host: CordisSupervisor,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut host = CordisSupervisor::for_home(&root.path().join("state")).unwrap();
        host.runtime.resources = root.path().join("runtime/cordis");
        let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cordis.py");
        let built = Command::new("python3")
            .arg("-B")
            .arg(tool)
            .args(["build", "--output"])
            .arg(&host.runtime.resources)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        Self { root, host }
    }

    fn plugin(&self, id: &str) -> CordisPlugin {
        self.script(id, SCRIPT)
    }

    fn script(&self, id: &str, script: &str) -> CordisPlugin {
        let entry = self.root.path().join(format!("{id}.mjs"));
        fs::write(&entry, script).unwrap();
        CordisPlugin {
            entry,
            id: id.to_owned(),
            sha256: hex::encode(digest(&SHA256, script.as_bytes())),
        }
    }

    fn data(&self, plugin: &str) -> PathBuf {
        self.host.runtime.home.join("cordis").join(plugin)
    }
}

fn scope(instance: &str, generation: u64) -> CordisScope {
    CordisScope {
        app: "sample".into(),
        instance: instance.to_owned(),
        generation,
        capabilities: vec!["sample.read".into()],
    }
}

fn process(value: &Value) -> PathBuf {
    PathBuf::from(format!("/proc/{}", value["pid"].as_u64().unwrap()))
}

async fn reaped(value: &Value) {
    timeout(Duration::from_secs(4), async {
        while process(value).exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn missing_or_invalid_node_does_not_fall_back_or_initialize_state() {
    let mut f = Fixture::new();
    let node = f.root.path().join("node");
    let marker = node.with_extension("started");
    fs::write(&node, "#!/bin/sh\n: > \"$0.started\"\necho v23.1.0\n").unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    f.host.runtime.search = f.root.path().as_os_str().to_owned();
    f.host.runtime.node = Some("node".into());
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_node_missing"
    );
    let err = f
        .host
        .mount(&f.plugin("sample"), scope("one", 1))
        .await
        .err()
        .unwrap();
    assert_eq!(err.code, "cordis_node_missing");
    assert!(!marker.exists());
    f.host.runtime.node = None;
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_node_version"
    );
    assert!(marker.exists());
    assert!(!f.host.runtime.home.exists());
}

#[tokio::test]
async fn altered_inventories_links_and_unapproved_entries_never_start_node() {
    let mut f = Fixture::new();
    let node = f.root.path().join("node");
    let marker = node.with_extension("started");
    fs::write(&node, "#!/bin/sh\n: > \"$0.started\"\n").unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    f.host.runtime.node = Some(node);
    let plugin = f.plugin("sample");
    let mut invalid = scope("one", 1);
    invalid.capabilities.push("plugin.install".to_owned());
    let err = f.host.mount(&plugin, invalid).await.err().unwrap();
    assert_eq!(err.code, "invalid_request");
    let err = f
        .host
        .invoke_cli(&plugin, scope("one", 1), "other.read", json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.code, "forbidden");
    fs::write(&plugin.entry, "export function apply() {}").unwrap();
    let err = f.host.mount(&plugin, scope("one", 1)).await.err().unwrap();
    assert_eq!(err.code, "cordis_entry_invalid");
    let dir = &f.host.runtime.resources;
    let script = dir.join("bootstrap.mjs");
    let bytes = fs::read(&script).unwrap();
    let original = f.root.path().join("original");
    fs::rename(&script, &original).unwrap();
    symlink(&original, &script).unwrap();
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_runtime_invalid"
    );
    fs::remove_file(&script).unwrap();
    fs::write(&script, b"changed").unwrap();
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_runtime_invalid"
    );
    fs::write(&script, bytes).unwrap();
    fs::write(dir.join("extra.mjs"), b"").unwrap();
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_runtime_invalid"
    );
    fs::remove_file(dir.join("extra.mjs")).unwrap();
    fs::write(dir.join("SHA256SUMS"), b"other").unwrap();
    assert_eq!(
        f.host.probe().await.unwrap_err().code,
        "cordis_runtime_invalid"
    );
    f.host.shutdown().await.unwrap();
    assert!(!marker.exists());
    assert!(!f.host.runtime.home.exists());
}

#[tokio::test]
#[ignore = "waits for the actual five-second probe timeout"]
async fn timed_out_version_check_is_reaped_before_probe_returns() {
    let mut f = Fixture::new();
    let node = f.root.path().join("node");
    fs::write(
        &node,
        "#!/bin/sh\necho $$ > \"$0.pid\"\nexec /bin/sleep 60\n",
    )
    .unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    f.host.runtime.node = Some(node.clone());
    assert_eq!(f.host.probe().await.unwrap_err().code, "cordis_timeout");
    let pid = fs::read_to_string(node.with_extension("pid")).unwrap();
    assert!(!Path::new("/proc").join(pid.trim()).exists());
    assert!(!f.host.runtime.home.exists());
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn real_service_reuses_a_module_isolates_plugins_and_retires_generations() {
    let f = Fixture::new();
    let version = f.host.probe().await.unwrap();
    assert!(version.starts_with("v24."));
    assert!(!f.host.runtime.home.exists());
    let a = f.plugin("sample-a");
    let b = f.plugin("sample-b");
    let first = f.host.mount(&a, scope("one", 1)).await.unwrap();
    let second = f.host.mount(&a, scope("two", u64::MAX)).await.unwrap();
    let other = f.host.mount(&b, scope("one", 1)).await.unwrap();
    let x = first.invoke("sample.read", json!({"n":1})).await.unwrap();
    let (y, z) = tokio::join!(
        second.invoke("sample.read", json!({"n":2})),
        other.invoke("sample.read", json!({"n":3}))
    );
    let (y, z) = (y.unwrap(), z.unwrap());
    assert_eq!(x["mode"], "service");
    let file = Path::new(x["entry"].as_str().unwrap());
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o400);
    assert_eq!(x["node"], version);
    assert_eq!(x["pid"], y["pid"]);
    assert_ne!(x["pid"], z["pid"]);
    assert!(process(&x).exists() && process(&z).exists());
    assert_eq!(y["generation"], u64::MAX.to_string());
    assert_eq!(y["instance"], "two");
    assert_eq!(y["moduleCalls"], 2);
    assert_eq!(y["calls"], 1);
    assert_eq!(z["moduleCalls"], 1);
    assert_eq!(z["plugin"], "sample-b");
    assert_eq!(x["cwd"], json!(f.data(&a.id)));
    assert_eq!(x["env"], json!({"HOME":x["cwd"],"TMPDIR":x["cwd"]}));
    assert_ne!(x["cwd"], z["cwd"]);
    assert_eq!(
        first
            .invoke("other.read", json!({}))
            .await
            .unwrap_err()
            .code,
        "forbidden"
    );
    first.unmount().await.unwrap();
    assert!(process(&x).exists());
    assert!(f.host.mount(&a, scope("one", 1)).await.is_err());
    let new = f.host.mount(&a, scope("one", 2)).await.unwrap();
    first.unmount().await.unwrap();
    assert!(first.invoke("sample.read", json!({})).await.is_err());
    assert_eq!(
        new.invoke("sample.read", json!({})).await.unwrap()["generation"],
        "2"
    );
    second.unmount().await.unwrap();
    new.unmount().await.unwrap();
    assert!(!process(&x).exists());
    assert!(!Path::new(x["entry"].as_str().unwrap()).exists());
    assert!(process(&z).exists());
    f.host.shutdown().await.unwrap();
    assert!(!process(&z).exists());
    assert!(other.invoke("sample.read", json!({})).await.is_err());
    assert!(f.host.mount(&a, scope("one", 3)).await.is_err());
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn real_cli_disposes_effects_and_reaps_each_private_process() {
    let f = Fixture::new();
    let p = f.plugin("sample");
    for n in 1..=2 {
        let v = f
            .host
            .invoke_cli(&p, scope("one", n), "sample.read", json!({"n":n}))
            .await
            .unwrap();
        assert_eq!(v["input"]["n"], n);
        assert_eq!(v["mode"], "cli");
        assert_eq!(v["moduleCalls"], 1);
        assert!(!process(&v).exists());
        assert!(!Path::new(v["entry"].as_str().unwrap()).exists());
    }
    assert_eq!(
        fs::read_to_string(f.data(&p.id).join("events")).unwrap(),
        "open one 1\nclose one 1\nopen one 2\nclose one 2\n"
    );
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn real_crash_or_hung_disposer_is_confined_to_one_plugin() {
    let f = Fixture::new();
    let p = f.plugin("stuck");
    let blocked = f.host.mount(&p, scope("stuck", 1)).await.unwrap();
    let pid = process(&blocked.invoke("sample.read", json!({})).await.unwrap());
    let crash = f
        .host
        .mount(&f.plugin("crash"), scope("one", 1))
        .await
        .unwrap();
    let survivor = f
        .host
        .mount(&f.plugin("live"), scope("one", 1))
        .await
        .unwrap();
    let fault = timeout(Duration::from_secs(6), blocked.unmount())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(fault.code, "cordis_timeout");
    assert!(!pid.exists());
    assert_eq!(blocked.unmount().await.unwrap_err().code, fault.code);
    assert!(
        crash
            .invoke("sample.read", json!({"exit":true}))
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(f.data("crash").join("attempts")).unwrap(),
        "once\n"
    );
    assert_eq!(
        survivor.invoke("sample.read", json!({})).await.unwrap()["plugin"],
        "live"
    );
    survivor.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn real_calls_are_correlated_and_cancelled_without_replay() {
    let f = Fixture::new();
    let service = f
        .host
        .mount(&f.plugin("sample"), scope("one", 1))
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        service.invoke("sample.read", json!({"n":1})),
        service.invoke("sample.read", json!({"n":2})),
    );
    let left = left.unwrap();
    assert_eq!(left["input"]["n"], 1);
    assert_eq!(right.unwrap()["input"]["n"], 2);
    let error = service
        .invoke("sample.read", json!({"fail":true}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "cordis_invoke_failed");
    assert!(!error.message.contains("private failure"));
    let large = service
        .invoke("sample.read", json!({"large":true}))
        .await
        .unwrap_err();
    assert_eq!(large.code, "cordis_size_limit");
    assert!(service.invoke("sample.read", json!({})).await.is_ok());
    let waiting = service.invoke("sample.read", json!({"wait":true}));
    assert!(timeout(Duration::from_millis(100), waiting).await.is_err());
    reaped(&left).await;
    assert!(service.invoke("sample.read", json!({})).await.is_err());
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn real_service_is_released_if_the_last_handle_is_dropped() {
    let f = Fixture::new();
    let plugin = f.plugin("sample");
    let service = f.host.mount(&plugin, scope("one", 1)).await.unwrap();
    let value = service.invoke("sample.read", json!({})).await.unwrap();
    drop(service);
    reaped(&value).await;
    assert_eq!(
        fs::read_to_string(f.data("sample").join("events")).unwrap(),
        "open one 1\nclose one 1\n"
    );
}
