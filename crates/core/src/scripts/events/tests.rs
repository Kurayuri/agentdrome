mod control;
mod pressure;

use super::*;
use crate::{Bundled, Grants, Origin, PackageChange, Store, package::PackageCandidate};
use agentdrome_contracts::{Capability, Effect, Invoke, Manifest, Visibility};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;
use tokio::time::{Duration, sleep, timeout};

const READ: &str = "counter.read";
const PRIMARY: &str = "counter.record";
const SECOND: &str = "counter.store";
const ENTRY: &str = r#"
import { appendFileSync as mark, existsSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
export function apply(ctx) {
  const { instance, mode, on } = ctx.ad
  const note = name => mark(instance + '-' + name, 'once\n')
  let borrowed
  note('open')
  ctx.effect(() => () => note('closed'))
  ctx.ad.handle('reader.help', () => ({ pid:process.pid, mode, events:typeof on }))
  ctx.ad.handle('reader.query', async (input,call) => {
    if (input.borrow) {
      borrowed = call.services['counter.read']
      note('borrowed')
      while (!existsSync(instance + '-finished')) await delay(5)
    }
    return 'ok'
  }, { inject:['counter.read'] })
  if (!on) return
  on('service.ready', hint => note(Object.keys(hint).join(',') === 'type' ? hint.type : 'leak'))
  on('ledger.updated', async hint => {
    if (borrowed) {
      try { await borrowed.call({}); note('escaped') }
      catch { note('refused') }
      finally { note('finished') }
      borrowed = undefined
    }
    if (existsSync(instance + '-slow')) {
      // This fixture observes only when the control frame reaches Node.
      // Local revocation can precede that point; no frame is persisted.
      if (existsSync(instance + '-observe-retire')) {
        let pending = ''
        const arrival = chunk => {
          const lines = (pending + chunk).split('\n')
          pending = lines.pop()
          for (const line of lines) {
            const frame = JSON.parse(line)
            if (frame.method === 'unsubscribe' && frame.params.instance === instance) {
              process.stdin.off('data', arrival)
              setImmediate(() => note('retiring'))
            }
          }
        }
        process.stdin.on('data', arrival)
      }
      note('started')
      while (!existsSync(instance + '-release')) await delay(5)
    }
    note(Object.keys(hint).join(',') === 'type' ? hint.type : 'leak')
  })
  on('ledger.updated', () => note('second'))
}
"#;

fn candidate() -> Outcome<PackageChange> {
    let manifest = Manifest::new("reader", "Reader", "")
        .version("1.0.0")
        .app("demo")
        .instance("default")
        .instance("other")
        .requires(READ)
        .capability(Capability::new("reader.query", "Dependent", Effect::Read).inject(READ))
        .capability(Capability::new("reader.help", "Independent", Effect::Read));
    let package = json!({"format":1,"id":"tools","version":"1.0.0","minimum_host":"0.2.1",
        "components":[{"runtime":"cordis","entry":"reader.mjs","manifest":manifest}],
        "resources":[{"path":"reader.mjs","sha256":hex::encode(Sha256::digest(ENTRY.as_bytes()))}]});
    let files = BTreeMap::from([
        (
            "manifest.json".into(),
            serde_json::to_vec(&package).unwrap(),
        ),
        ("reader.mjs".into(), ENTRY.as_bytes().to_vec()),
    ]);
    Ok(PackageChange::Install(Arc::new(
        PackageCandidate::from_files(files)?,
    )))
}

struct Fixture {
    _root: TempDir,
    core: Arc<Core>,
    data: PathBuf,
}

impl Fixture {
    async fn new() -> anyhow::Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("state"))?;
        let node = store.identity(None, Some("service-events"))?;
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
        let mut programs = vec![];
        for (id, write) in [("primary", PRIMARY), ("alternate", SECOND)] {
            let path = root.path().join(id);
            crate::process::fixture::executable(
                &path,
                r#"#!/bin/sh
set -eu
read -r frame
case "$frame" in
  *'"capability":"counter.read"'*) echo unexpected >> "$AGENTDROME_HOME/reads";;
esac
echo '{"jsonrpc":"2.0","id":1,"result":{"changed":true,"secret":"fixture-response"}}'
"#,
            )?;
            programs.push(Bundled::fixture(
                path,
                Manifest::new(id, id, "")
                    .capability(
                        Capability::new(READ, "Read", Effect::Read).visibility(Visibility::Private),
                    )
                    .capability(Capability::new(write, "Write", Effect::Write)),
            ));
        }
        let grants =
            Grants::default().invalidates(READ, &[PRIMARY, SECOND], |_, v| v["changed"] == true);
        let data = store.home().join("cordis/reader");
        let core = Core::open(store, node, programs, grants).await?;
        core.scripts.test_runtime(runtime);
        let change = candidate()?;
        let preview = core.preview_package(change.clone()).await?;
        core.apply_package(change, &preview, || Ok(())).await?;
        let f = Self {
            _root: root,
            core,
            data,
        };
        for instance in ["default", "other"] {
            f.bind(instance, "primary").await?;
        }
        f.grant(true).await?;
        f.manage("plugin.enable", json!({"id":"reader"})).await?;
        Ok(f)
    }

    async fn manage(&self, name: &str, args: Value) -> Outcome<()> {
        let receipt = self
            .core
            .invoke(Invoke::new(name, args), Origin::Cli)
            .await?;
        self.core
            .confirm(&receipt.operation_id.unwrap(), Origin::Cli)
            .await?;
        Ok(())
    }

    async fn grant(&self, approved: bool) -> Outcome<()> {
        let allow = if approved { vec![READ] } else { vec![] };
        self.manage("plugin.authorize", json!({"id":"reader","allow":allow}))
            .await
    }

    async fn bind(&self, instance: &str, plugin: &str) -> Outcome<()> {
        self.manage(
            "plugin.bind",
            json!({"app":"demo","capability":READ,"instance":instance,"plugin":plugin}),
        )
        .await
    }

    async fn write(&self, instance: &str, cap: &str) -> Outcome<()> {
        let mut request = Invoke::new(cap, json!({"body":"fixture-body"})).app("demo");
        request.instance = instance.into();
        self.core.service(&request, "fixture", None).await?;
        Ok(())
    }

    async fn help(&self) -> Outcome<Value> {
        Ok(self
            .core
            .invoke(
                Invoke::new("reader.help", json!({})).app("demo"),
                Origin::Local,
            )
            .await?
            .result)
    }

    async fn subscription(&self, instance: &str) -> CordisSubscription {
        let target = plan::Target {
            app: "demo".into(),
            instance: instance.into(),
        };
        timeout(Duration::from_secs(4), async {
            loop {
                let lane = self
                    .core
                    .scripts
                    .workers
                    .lock()
                    .unwrap()
                    .get("reader")
                    .cloned();
                if let Some(lane) = lane
                    && let Some(sub) = lane.lock().await.subscription(&target)
                    && sub.active()
                {
                    break sub;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("subscription for {instance}: {}", self.core.script_status()))
    }

    fn count(&self, name: &str) -> usize {
        fs::read_to_string(self.data.join(name))
            .unwrap_or_default()
            .lines()
            .count()
    }

    async fn wait(&self, name: &str, count: usize) {
        timeout(Duration::from_secs(4), async {
            while self.count(name) < count {
                sleep(Duration::from_millis(5)).await
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "expected {name} x {count}, found {}: {}",
                self.count(name),
                self.core.script_status()
            )
        });
        assert_eq!(self.count(name), count, "{name}");
    }
}
