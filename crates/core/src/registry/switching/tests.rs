//! Integration through the same management entrypoints as CLI and Web.
use super::*;
use crate::{Bundled, Origin, Store, WebChange, policy::Scope};
use agentdrome_contracts::{Binding, Capability, Effect, Manifest};
use serde_json::{Value, json};
use std::{fs, path::Path, pin::pin};
use tokio::{
    task::JoinHandle,
    time::{sleep, timeout},
};

fn program(home: &Path, manifest: Manifest, body: &str) -> Bundled {
    let exe = home.join(&manifest.id);
    crate::process::fixture::executable(
        &exe,
        format!("#!/bin/sh\nset -eu\nread -r frame\n{body}\n"),
    )
    .unwrap();
    Bundled::fixture(exe, manifest)
}

fn target(id: &str, instance: &str) -> Binding {
    Binding {
        capability: "data.query".into(),
        app: "demo".into(),
        instance: instance.into(),
        plugin: id.into(),
    }
}

fn change(id: &str) -> WebChange {
    WebChange::Binding {
        target: target(id, "default"),
        scope: Scope::Target,
        remove: false,
    }
}

async fn preview(core: &Core, req: Invoke) -> Outcome<String> {
    Ok(core.invoke(req, Origin::Cli).await?.operation_id.unwrap())
}

async fn apply(core: &Core, req: Invoke) -> Outcome<()> {
    let ticket = preview(core, req).await?;
    core.confirm(&ticket, Origin::Cli).await?;
    Ok(())
}

async fn open(home: &Path) -> anyhow::Result<Arc<Core>> {
    let store = Store::open(home)?;
    let node = store.identity(None, Some("fixture"))?;
    let mut plugins = vec![];
    for provider in ["first", "second"] {
        plugins.push(program(
            home,
            Manifest::new(provider, provider, "").capability(Capability::new(
                "data.query",
                "Data",
                Effect::Read,
            )),
            &format!(
                r#"echo run >> "$AGENTDROME_HOME/{provider}.log"
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":"{provider}"}}'"#
            ),
        ));
    }
    let consumer = Manifest::new("brief", "Brief", "")
        .requires("data.query")
        .capability(Capability::new("brief.read", "Brief", Effect::Read).inject("data.query"))
        .capability(Capability::new("brief.help", "Help", Effect::Read));
    plugins.push(program(
        home,
        consumer,
        r#"
case "$frame" in
    *'"capability":"brief.help"'*) echo '{"jsonrpc":"2.0","id":1,"result":"help"}'; exit;;
    *'"slow":true'*) echo waiting > "$AGENTDROME_HOME/started"
       while [ ! -f "$AGENTDROME_HOME/release" ]; do /bin/sleep 0.01; done;;
esac
echo '{"jsonrpc":"2.0","id":2,"method":"host.call","params":{"capability":"data.query","input":{}}}'
read -r reply
printf '{"jsonrpc":"2.0","id":1,"result":%s}\n' "$reply"
"#,
    ));
    let host = Core::open(store, node, plugins, Grants::default()).await?;
    for instance in ["default", "other"] {
        apply(
            &host,
            Invoke::new("plugin.bind", json!(target("first", instance))),
        )
        .await?;
    }
    Ok(host)
}

async fn query(core: &Core, name: &str, instance: &str, slow: bool) -> Outcome<Value> {
    let mut request = Invoke::new(name, json!({"slow":slow})).app("demo");
    request.instance = instance.to_owned();
    Ok(core.invoke(request, Origin::Local).await?.result)
}

async fn in_flight(core: &Arc<Core>, home: &Path) -> JoinHandle<Outcome<Value>> {
    let host = core.clone();
    let running = tokio::spawn(async move { query(&host, "brief.read", "default", true).await });
    timeout(Duration::from_secs(3), async {
        while !home.join("started").is_file() {
            assert!(
                !running.is_finished(),
                "caller failed before reaching the fixture"
            );
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    running
}

#[tokio::test]
async fn confirmed_web_swap_drains_the_old_tree_not_siblings_or_other_targets() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let core = open(home).await?;
    let caller = in_flight(&core, home).await;
    let plan = core.web_change(change("second"), None, || Ok(())).await?;
    assert_eq!(query(&core, "data.query", "default", false).await?, "first");
    let mut switch = pin!(core.web_change(change("second"), Some(&plan), || Ok(())));
    assert!(futures_util::poll!(&mut switch).is_pending());
    for name in ["data.query", "brief.read"] {
        let err = query(&core, name, "default", false).await.unwrap_err();
        assert_eq!(err.code, "busy");
    }
    let state = core
        .explain_resolution(
            json!({"app":"demo","instance":"default","version":1,"capability":"brief.read"}),
        )
        .await?;
    assert_eq!(state["state"]["execution"], "draining");
    assert_eq!(query(&core, "brief.help", "default", false).await?, "help");
    assert_eq!(
        query(&core, "brief.read", "other", false).await?["result"],
        "first"
    );
    fs::write(home.join("release"), "")?;
    assert_eq!(caller.await??["result"], "first");
    assert_eq!(switch.await?, plan);
    assert_eq!(
        query(&core, "brief.read", "default", false).await?["result"],
        "second"
    );
    assert_eq!(query(&core, "data.query", "other", false).await?, "first");
    Ok(())
}

#[tokio::test]
async fn revocation_interrupts_cli_drain_and_reenable_does_not_revive_the_old_request()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let core = open(home).await?;
    let caller = in_flight(&core, home).await;
    let ticket = preview(
        &core,
        Invoke::new("plugin.bind", json!(target("second", "default"))),
    )
    .await?;
    let mut switch = pin!(core.confirm(&ticket, Origin::Cli));
    assert!(futures_util::poll!(&mut switch).is_pending());
    for action in ["plugin.disable", "plugin.enable"] {
        timeout(
            Duration::from_secs(2),
            apply(&core, Invoke::new(action, json!({"id":"first"}))),
        )
        .await??;
    }
    assert_eq!(switch.await.err().unwrap().code, "conflict");
    fs::write(home.join("release"), "")?;
    assert_eq!(caller.await?.unwrap_err().code, "forbidden");
    assert!(!home.join("first.log").exists());
    assert!(!home.join("second.log").exists());
    assert_eq!(query(&core, "data.query", "default", false).await?, "first");
    Ok(())
}

#[tokio::test]
async fn cancellation_timeout_and_invalid_candidate_leave_the_authorized_route_available()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let core = open(home).await?;
    let caller = in_flight(&core, home).await;
    let plan = core.web_change(change("second"), None, || Ok(())).await?;
    {
        let mut switch = pin!(core.web_change(change("second"), Some(&plan), || Ok(())));
        assert!(futures_util::poll!(&mut switch).is_pending());
    }
    assert_eq!(query(&core, "data.query", "default", false).await?, "first");
    {
        let epoch = core.generation().await;
        let drain = core
            .lifecycle
            .start_drain(epoch, |key| key.plugin == "brief")?;
        let timed_out = drain
            .wait(epoch, Duration::from_millis(10))
            .await
            .unwrap_err();
        assert_eq!(timed_out.code, "busy");
    }
    assert_eq!(
        query(&core, "brief.read", "default", false).await?["result"],
        "first"
    );
    let mut switch = pin!(core.web_change(change("second"), Some(&plan), || Ok(())));
    assert!(futures_util::poll!(&mut switch).is_pending());
    fs::remove_file(home.join("second"))?;
    fs::write(home.join("release"), "")?;
    assert_eq!(caller.await??["result"], "first");
    assert_eq!(switch.await.unwrap_err().code, "plugin_unavailable");
    assert_eq!(query(&core, "data.query", "default", false).await?, "first");
    assert!(!home.join("second.log").exists());
    Ok(())
}

#[tokio::test]
async fn optional_callback_cannot_borrow_another_calls_drain_or_reenter_a_retired_route()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let core = open(home).await?;
    let snapshot = core.registry.pin().await;
    let request = Invoke::new("data.query", json!({})).app("demo");
    let key = ServiceKey::for_request(&core.node.id, &request, "first", 1);
    let generation = core.lifecycle.observe(&snapshot, &core.grants, &key);
    let caller = in_flight(&core, home).await;
    let plan = core.web_change(change("second"), None, || Ok(())).await?;
    let mut switch = pin!(core.web_change(change("second"), Some(&plan), || Ok(())));
    assert!(futures_util::poll!(&mut switch).is_pending());
    let unrelated = ["brief.help".to_owned()];
    let attempt = || {
        core.lifecycle
            .enter(key.clone(), generation, &snapshot, &core.grants, &unrelated)
    };
    assert_eq!(attempt().err().unwrap().code, "busy");
    fs::write(home.join("release"), "")?;
    assert_eq!(caller.await??["result"], "first");
    switch.await?;
    assert_eq!(attempt().err().unwrap().code, "conflict");
    assert_eq!(
        core.lifecycle
            .enter(key.clone(), generation, &snapshot, &core.grants, &[])
            .err()
            .unwrap()
            .code,
        "conflict"
    );
    let mut other = key.clone();
    other.instance = "other".into();
    drop(
        core.lifecycle
            .enter(other, generation, &snapshot, &core.grants, &unrelated)?,
    );
    Ok(())
}

#[tokio::test]
async fn lost_apply_reply_is_audited_as_unknown_and_never_replayed() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let store = Store::open(home)?;
    let node = store.identity(None, Some("fixture"))?;
    let writer = program(
        home,
        Manifest::new("writer", "Writer", "").capability(Capability::new(
            "sample.edit",
            "Edit",
            Effect::Write,
        )),
        r#"
case "$frame" in
   *'"phase":"apply"'*) echo committed >> "$AGENTDROME_HOME/changes"; exit 1;;
   *) echo '{"jsonrpc":"2.0","id":1,"result":{"reviewed":true}}';;
esac
"#,
    );
    let host = Core::open(store, node, vec![writer], Grants::default()).await?;
    let ticket = preview(&host, Invoke::new("sample.edit", json!({}))).await?;
    assert_eq!(
        host.confirm(&ticket, Origin::Cli).await.err().unwrap().code,
        "outcome_unknown"
    );
    assert_eq!(
        host.confirm(&ticket, Origin::Cli).await.err().unwrap().code,
        "expired"
    );
    assert_eq!(fs::read_to_string(home.join("changes"))?, "committed\n");
    let audit = host.store.audit()?;
    assert_eq!(audit[0].status, "unknown");
    assert_eq!(audit[0].operation, audit[1].operation);
    Ok(())
}

mod admission;
mod events;
mod invalidations;
