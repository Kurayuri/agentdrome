//! Core dispatch with a real Node worker and synchronous v1 callbacks. Use
//! a fixed registry to test the executor separately from package installation.
mod audit;

use super::*;
use crate::{CordisPlugin, CordisSupervisor, Core, Origin};
use anyhow::Context;
use serde_json::Value;
use std::{path::Path, process::Command, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

const SCRIPT: &str = r#"
import { appendFileSync, existsSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
export const apply = definePlugin({
  protocol: 1, id: 'brief',
  requires: ['metric.read', 'metric.write', 'report.read'],
  capabilities: [
    { id: 'brief.show', effect: 'read', inject: ['metric.read'] },
    { id: 'brief.help', effect: 'read' },
  ],
}, ctx => {
  const stamp = phase => appendFileSync('marks', phase + ' ' + ctx.ad.mode + '\n')
  ctx.effect(() => { stamp('open'); return () => stamp('close') })
  ctx.ad.handle('brief.show', async input => {
    if (input.wait) {
      stamp('waiting')
      while (!existsSync('go')) await delay(5)
    }
    if (input.bad) return 'wrong schema'
    if (input.fail) throw new Error(input.fail)
    if (input.many) {
      for (let i = 0; i < 70; i++) await ctx.ad.call('metric.read', {})
      return {data: true}
    }
    return { pid: process.pid, mode: ctx.ad.mode, data: await ctx.ad.call('metric.read', input) }
  })
  ctx.ad.handle('brief.help', async input => {
    if (input.try) return ctx.ad.call(input.try, {}).catch(e => e.code)
    return { pid: process.pid, mode: ctx.ad.mode }
  })
})
"#;

fn native(home: &Path, manifest: Manifest, body: &str) -> Bundled {
    let path = home.join(&manifest.id);
    crate::process::fixture::executable(
        &path,
        format!("#!/bin/sh\nset -eu\nread -r frame\n{body}\n"),
    )
    .unwrap();
    Bundled::fixture(path, manifest)
}

pub(crate) async fn host(path: &Path) -> anyhow::Result<Arc<Core>> {
    let store = Store::open(&path.join("state"))?;
    let node = store.identity(None, Some("fixture"))?;
    let home = store.home();
    let mut runtime = CordisSupervisor::for_home(home)?;
    let resources = path.join("runtime/cordis");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("python3")
        .arg("-B")
        .arg(root.join("scripts/cordis.py"))
        .args(["build", "--output"])
        .arg(&resources)
        .output()?;
    assert!(output.status.success());
    runtime.resources_for_test(resources);
    let sdk = fs::read_to_string(root.join("packages/cordis-sdk/index.mjs"))?;
    let entry = path.join("brief.mjs");
    fs::write(&entry, sdk + SCRIPT)?;
    let script = CordisPlugin {
        id: "brief".into(),
        sha256: digest(&entry)?,
        entry,
    };
    let manifest = Manifest::new("brief", "Brief", "")
        .app("demo")
        .requires("metric.read")
        .requires("metric.write")
        .requires("report.read")
        .capability(
            Capability::new("brief.show", "Show", Effect::Read)
                .inject("metric.read")
                .output(json!({"type":"object","required":["data"]})),
        )
        .capability(Capability::new("brief.help", "Help", Effect::Read));
    let metric = native(
        home,
        Manifest::new("metric", "Metric", "")
            .capability(
                Capability::new("metric.read", "Read", Effect::Read)
                    .visibility(Visibility::Private),
            )
            .capability(Capability::new("metric.write", "Write", Effect::Write))
            .capability(Capability::new("metric.extra", "Undeclared", Effect::Read)),
        r#"printf '%s\n' "$frame" >> "$AGENTDROME_HOME/seen"
printf '{"jsonrpc":"2.0","id":1,"result":{"total":7}}\n'"#,
    );
    let report = native(
        home,
        Manifest::new("report", "Report", "")
            .requires("brief.show")
            .requires("brief.help")
            .capability(Capability::new("report.read", "Report", Effect::Read))
            .capability(
                Capability::new("report.cached", "Summary", Effect::Read).inject("brief.show"),
            )
            .capability(Capability::new("report.change", "Change", Effect::Write)),
        r#"case "$frame" in
    *'"capability":"report.cached"'*) echo called >> "$AGENTDROME_HOME/dispatched"
        echo '{"jsonrpc":"2.0","id":1,"result":"local"}'
        exit 0 ;;
    *'"loop":true'*) echo '{"jsonrpc":"2.0","id":2,"method":"host.call","params":{"capability":"brief.help","input":{"try":"report.read"}}}';;
    *) echo '{"jsonrpc":"2.0","id":2,"method":"host.call","params":{"capability":"brief.show","input":{"query":true}}}';;
esac
read -r reply
printf '{"jsonrpc":"2.0","id":1,"result":%s}\n' "$reply""#,
    );
    let grants = Grants::default();
    let mut registry = Registry::load(&store, vec![metric, report], &grants).await?;
    registry
        .config
        .installed
        .insert("brief".into(), script.sha256.clone());
    registry
        .config
        .manifests
        .insert("brief".into(), manifest.clone());
    registry
        .config
        .grants
        .insert("brief".into(), BTreeSet::from(["metric.read".into()]));
    registry.plugins.insert(
        "brief".into(),
        Plugin {
            info: PluginInfo {
                package_id: None,
                enabled: true,
                builtin: false,
                status: "ready".into(),
                execution: Some(ExecutionKind::Cordis),
                source: Some(PluginSource::Installed),
                grants: vec!["metric.read".into()],
                missing_grants: vec![],
                error: None,
                manifest,
            },
            source: PluginSource::Installed,
            program: Program::Cordis(script),
        },
    );
    let core = Core::assemble(store, node, registry, grants);
    core.scripts.test_runtime(runtime);
    Ok(core)
}

async fn invoke(core: &Core, name: &str, args: Value) -> Outcome<Value> {
    let req = Invoke::new(name, args).app("demo");
    Ok(core.invoke(req, Origin::Local).await?.result)
}

async fn manage(core: &Core, name: &str, args: Value) -> Outcome<()> {
    let id = core
        .invoke(Invoke::new(name, args), Origin::Cli)
        .await?
        .operation_id
        .unwrap();
    core.confirm(&id, Origin::Cli).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn a_v1_handler_needs_a_ready_script_even_on_a_cache_hit() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let assets = tmp.path().join("runtime/cordis");
    let offline = tmp.path().join("offline");
    let dispatched = core.store.home().join("dispatched");
    fs::rename(&assets, &offline)?;
    assert!(invoke(&core, "report.cached", json!({})).await.is_err());
    assert!(!dispatched.exists());
    fs::rename(offline, assets)?;
    assert_eq!(invoke(&core, "report.cached", json!({})).await?, "local");
    assert_eq!(fs::read_to_string(dispatched)?, "called\n");
    assert!(!core.store.home().join("seen").exists());
    let marks = core.store.home().join("cordis/brief/marks");
    assert_eq!(fs::read_to_string(marks)?, "open cli\nclose cli\n");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn temporary_scopes_round_trip_and_cannot_escalate() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let result = invoke(&core, "report.read", json!({})).await?;
    let brief = &result["result"];
    assert_eq!(brief["data"]["total"], 7, "{result}");
    assert_eq!(brief["mode"], "cli");
    let seen = core.store.home().join("seen");
    let call: Value = serde_json::from_str(fs::read_to_string(&seen)?.trim())?;
    assert_eq!(call["params"]["app"], "demo", "{call}");
    assert_eq!(call["params"]["instance"], "default");
    assert_eq!(call["params"]["local_node"], core.node.id);
    assert_eq!(call["params"]["input"], json!({"query":true}));
    assert_eq!(
        invoke(&core, "brief.show", json!({"bad":true}))
            .await
            .unwrap_err()
            .code,
        "plugin_protocol"
    );
    for name in ["metric.write", "metric.extra", "plugin.enable"] {
        let denied = invoke(&core, "brief.help", json!({"try":name})).await?;
        assert!(denied.is_string(), "{denied}");
    }
    let cycle = timeout(
        Duration::from_secs(5),
        invoke(&core, "report.read", json!({"loop":true})),
    )
    .await??;
    assert!(cycle["result"].is_string(), "{cycle}");
    assert_eq!(fs::read_to_string(&seen)?.lines().count(), 1);
    let entries = core.audit_for(Origin::Cli)?;
    assert_eq!(entries.len(), 6);
    let last = chain(&entries[0])?;
    assert_eq!(last["steps"].as_array().unwrap().len(), 2);
    assert_eq!(last["steps"][1]["blocked"], json!(["cycle"]));
    assert_eq!(chain(&entries[4])?["steps"][0]["status"], "protocol");
    let contents = serde_json::to_string(&entries)?;
    for hidden in [
        "metric.write",
        "metric.extra",
        "plugin.enable",
        "wrong schema",
    ] {
        assert!(!contents.contains(hidden));
    }
    Ok(())
}
#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn serving_host_withdraws_the_proxy_without_restarting_an_independent_handler()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let server = core.start_script_services();
    let first = invoke(&core, "brief.show", json!({}))
        .await
        .context("initial mount")?;
    assert_eq!(first["mode"], "service");
    let data = core.store.home().join("cordis/brief");
    let marks = data.join("marks");
    let slow = core.clone();
    let task = tokio::spawn(async move { invoke(&slow, "brief.show", json!({"wait":true})).await });
    timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(&marks)
            .unwrap_or_default()
            .contains("waiting")
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    manage(&core, "plugin.authorize", json!({"id":"brief", "allow":[]})).await?;
    assert_eq!(
        timeout(Duration::from_secs(3), task)
            .await??
            .unwrap_err()
            .code,
        "forbidden"
    );
    let audit = core.audit_for(Origin::Cli)?;
    let interrupted = audit
        .iter()
        .find(|row| row.status == "cordis_chain")
        .unwrap();
    assert_eq!(chain(interrupted)?["steps"][0]["status"], "forbidden");
    fs::write(data.join("go"), "ok")?;
    assert!(invoke(&core, "brief.show", json!({})).await.is_err());
    let help = invoke(&core, "brief.help", json!({}))
        .await
        .context("after withdrawal")?;
    assert_eq!(first["pid"], help["pid"]);
    manage(
        &core,
        "plugin.authorize",
        json!({"id":"brief","allow":["metric.read"]}),
    )
    .await?;
    let second = invoke(&core, "brief.show", json!({}))
        .await
        .context("regrant")?;
    assert_eq!(first, second);
    assert_eq!(
        fs::read_to_string(core.store.home().join("seen"))?
            .lines()
            .count(),
        2
    );
    manage(&core, "plugin.disable", json!({"id":"brief"})).await?;
    timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(&marks)
            .unwrap_or_default()
            .contains("close service")
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(invoke(&core, "brief.help", json!({})).await.is_err());
    manage(&core, "plugin.enable", json!({"id":"brief"})).await?;
    let third = invoke(&core, "brief.show", json!({}))
        .await
        .context("re-enable")?;
    assert_ne!(first["pid"], third["pid"]);
    server.shutdown().await?;
    let effects = fs::read_to_string(&marks)?;
    assert_eq!(effects.matches("open service").count(), 2, "{effects}");
    assert_eq!(effects.matches("close service").count(), 2, "{effects}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Node.js 24 and offline Cordis assets"]
async fn cancelled_package_trials_dispose_before_the_committed_scope_resumes() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let core = host(tmp.path()).await?;
    let server = core.start_script_services();
    let mut active = invoke(&core, "brief.help", json!({})).await?;
    let registry = core.registry.pin().await;
    let ids = ["brief".to_owned()];
    for step in 0..4 {
        let trial = core
            .stage_scripts(&registry, &registry, &ids, &|| Ok(()))
            .await?;
        // Both an explicit refusal at commit and loss of the requesting task
        // must dispose the candidate before the original scope can resume.
        if step % 2 == 0 {
            trial.cancel().await;
        } else {
            drop(trial);
        }
        let next = timeout(
            Duration::from_secs(5),
            invoke(&core, "brief.help", json!({})),
        )
        .await??;
        assert_ne!(active["pid"], next["pid"]);
        active = next;
    }
    server.shutdown().await?;
    let effects = fs::read_to_string(core.store.home().join("cordis/brief/marks"))?;
    assert_eq!(effects, "open service\nclose service\n".repeat(9));
    Ok(())
}

fn chain(row: &agentdrome_contracts::Audit) -> anyhow::Result<Value> {
    assert_eq!(row.status, "cordis_chain");
    assert!(serde_json::to_vec(&row)?.len() <= 12 * 1024);
    uuid::Uuid::parse_str(row.operation.as_ref().unwrap())?;
    Ok(serde_json::from_str(&row.message)?)
}
