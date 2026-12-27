use super::*;
use crate::{ServiceEvent, ServiceEvents};

async fn subscribe(host: &Arc<Core>, instance: &str) -> Outcome<ServiceEvents> {
    let mut req = Invoke::new("brief.help", json!({})).app("demo");
    req.instance = instance.into();
    let report = host
        .explain_resolution(
            json!({"app":req.app,"instance":instance,"capability":req.capability,"version":1}),
        )
        .await?;
    let generation = report["state"]["generation"].as_u64().unwrap();
    host.watch_service(&req, "brief", generation, "data.query")
        .await
}

fn binding_to(name: &str) -> Invoke {
    Invoke::new("plugin.bind", json!(target(name, "default")))
}

async fn expect(stream: &mut ServiceEvents, event: ServiceEvent) {
    let actual = timeout(Duration::from_secs(2), stream.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, event);
    assert!(futures_util::poll!(pin!(stream.changed())).is_pending());
}

#[tokio::test]
async fn announcements_are_scoped_and_duplicate_configurations_are_silent() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let mut here = subscribe(&core, "default").await?;
    let mut other = subscribe(&core, "other").await?;
    assert!(subscribe(&core, "default").await.is_err());
    apply(&core, binding_to("first")).await?;
    assert!(futures_util::poll!(pin!(here.changed())).is_pending());
    apply(&core, binding_to("second")).await?;
    expect(&mut here, ServiceEvent::Ready).await;
    for (action, expected) in [
        ("plugin.disable", ServiceEvent::Lost),
        ("plugin.enable", ServiceEvent::Ready),
    ] {
        apply(&core, Invoke::new(action, json!({"id":"second"}))).await?;
        expect(&mut here, expected).await;
    }
    assert!(futures_util::poll!(pin!(other.changed())).is_pending());
    drop(here);
    assert!(subscribe(&core, "default").await?.active());
    assert!(!temp.path().join("state/first.log").exists());
    Ok(())
}

#[tokio::test]
async fn a_lagged_receiver_rechecks_once_and_a_retired_one_never_resumes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let mut events = subscribe(&core, "default").await?;
    for _ in 0..100 {
        apply(&core, binding_to("second")).await?;
        apply(&core, binding_to("first")).await?;
    }
    expect(&mut events, ServiceEvent::Ready).await;
    apply(&core, binding_to("second")).await?;
    for action in ["plugin.disable", "plugin.enable"] {
        apply(&core, Invoke::new(action, json!({"id":"brief"}))).await?;
    }
    let mut fresh = subscribe(&core, "default").await?;
    assert!(!events.active());
    assert_eq!(events.changed().await.unwrap_err().code, "forbidden");
    drop(events);
    apply(&core, binding_to("first")).await?;
    expect(&mut fresh, ServiceEvent::Ready).await;
    drop(core);
    assert!(fresh.changed().await.is_err());
    Ok(())
}

#[tokio::test]
async fn notifications_cannot_choose_a_foreign_node_or_undeclared_dependency() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let mut req = Invoke::new("brief.help", json!({})).app("demo");
    let snapshot = core.registry.pin().await;
    let key = ServiceKey::for_request(&core.node.id, &req, "brief", 1);
    let activation = core.lifecycle.observe(&snapshot, &core.grants, &key);
    for dep in ["plugin.enable", "another.read", "brief.read"] {
        assert!(
            core.watch_service(&req, "brief", activation, dep)
                .await
                .is_err()
        );
    }
    req.node = "foreign".into();
    assert!(
        core.watch_service(&req, "brief", activation, "data.query")
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn revoking_an_optional_grant_retires_all_old_resources_even_after_regrant()
-> anyhow::Result<()> {
    use agentdrome_contracts::Visibility;
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let store = Store::open(home)?;
    let node = store.identity(None, Some("fixture"))?;
    let source = program(
        home,
        Manifest::new("ledger", "Ledger", "").capability(
            Capability::new("fixture.query", "Report", Effect::Read)
                .visibility(Visibility::Private),
        ),
        "exit 1",
    );
    let host = Core::open(store, node, vec![source], Grants::default()).await?;
    let client = Manifest::new("listener", "Listener", "")
        .requires("fixture.query")
        .capability(Capability::new("listener.show", "Show", Effect::Read));
    let script = home.join("client");
    let reply = json!({"jsonrpc":"2.0","id":1,"result":client});
    crate::process::fixture::executable(
        &script,
        format!("#!/bin/sh\nread -r frame\nprintf '%s\\n' '{reply}'\n"),
    )?;
    host.install(&script, &[]).await?;
    apply(
        &host,
        Invoke::new("plugin.enable", json!({"id":"listener"})),
    )
    .await?;
    let req = Invoke::new("listener.show", json!({})).app("demo");
    let key = ServiceKey::for_request(&host.node.id, &req, "listener", 1);
    let observe = |r: &Registry| host.lifecycle.observe(r, &host.grants, &key);
    let initial = observe(&*host.registry.pin().await);
    let subscribe = |g| host.watch_service(&req, "listener", g, "fixture.query");
    assert!(subscribe(initial).await.is_err());
    let grant = |allow: bool| {
        Invoke::new(
            "plugin.authorize",
            json!({"id":"listener","allow":if allow {vec!["fixture.query"]} else {vec![]}}),
        )
    };
    apply(&host, grant(true)).await?;
    let generation = observe(&*host.registry.pin().await);
    let mut old = subscribe(generation).await?;
    let scope = host.service_resources(&req, "listener", generation).await?;
    apply(&host, grant(false)).await?;
    assert!(!scope.active());
    apply(&host, grant(true)).await?;
    let current = observe(&*host.registry.pin().await);
    assert_ne!(generation, current);
    let new = subscribe(current).await?;
    assert!(!old.active());
    assert_eq!(old.changed().await.unwrap_err().code, "forbidden");
    drop(old);
    assert!(new.active());
    Ok(())
}
