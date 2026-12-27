//! Unit fixtures exercise the admitted writer boundary. Product contracts and
//! the real outbox/ledger programs are tested by the distribution separately.
use super::*;
use crate::{ServiceEvent, ServiceEvents};
use agentdrome_contracts::Visibility;

const READ: &str = "counter.read";
const WRITE: &str = "counter.record";

async fn host(home: &Path, private: bool) -> anyhow::Result<Arc<Core>> {
    let store = Store::open(home)?;
    let node = store.identity(None, Some("events"))?;
    let view = |id| {
        let mut read = Capability::new(READ, "Read", Effect::Read);
        if private {
            read = read.visibility(Visibility::Private);
        }
        Manifest::new(id, id, "").capability(read)
    };
    let programs = vec![
        program(
            home,
            view("primary").capability(
                Capability::new(WRITE, "Record", Effect::Write)
                    .output(json!({"type":"object","required":["changed"]})),
            ),
            r#"
case "$frame" in
    *'"fail":true'*) exit 1;;
    *'"bad":true'*) echo '{"jsonrpc":"2.0","id":1,"result":{}}';;
    *'"noop":true'*) echo '{"jsonrpc":"2.0","id":1,"result":{"changed":false}}';;
    *) echo '{"jsonrpc":"2.0","id":1,"result":{"changed":true,"text":"private"}}';;
esac"#,
        ),
        program(
            home,
            view("alternate").capability(Capability::new("counter.stage", "Stage", Effect::Write)),
            r#"echo '{"jsonrpc":"2.0","id":1,"result":{"changed":true}}'"#,
        ),
    ];
    let grants = Grants::default()
        .invalidates(READ, &[WRITE, "counter.stage"], |_, result| {
            result["changed"] == true
        })
        .global_group(&[READ])
        .default_group("primary", &[READ]);
    let core = Core::open(store, node, programs, grants).await?;
    let manifest = Manifest::new("reader", "Reader", "")
        .requires(READ)
        .capability(Capability::new("reader.show", "Read", Effect::Read))
        .capability(Capability::new("reader.help", "Help", Effect::Read));
    let reply = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    let path = home.join("client");
    crate::process::fixture::executable(
        &path,
        format!("#!/bin/sh\nread -r frame\nprintf '%s\\n' '{reply}'\n"),
    )?;
    core.install(&path, &[READ.into()]).await?;
    apply(&core, Invoke::new("plugin.enable", json!({"id":"reader"}))).await?;
    Ok(core)
}

async fn listen(
    core: &Arc<Core>,
    operation: &str,
    app: &str,
    instance: &str,
) -> Outcome<ServiceEvents> {
    let mut req = Invoke::new(operation, json!({})).app(app);
    req.instance = instance.into();
    let key = ServiceKey::for_request(&core.node.id, &req, "reader", 1);
    let activation = core
        .lifecycle
        .observe(&*core.registry.pin().await, &core.grants, &key);
    core.watch_service(&req, "reader", activation, READ).await
}

fn write(input: Value) -> Invoke {
    Invoke::new(WRITE, input).app("demo")
}

async fn silent(stream: &mut ServiceEvents) {
    assert!(futures_util::poll!(pin!(stream.changed())).is_pending());
}

async fn event(stream: &mut ServiceEvents, expected: ServiceEvent) {
    assert_eq!(
        timeout(Duration::from_secs(2), stream.changed())
            .await
            .unwrap()
            .unwrap(),
        expected
    );
    silent(stream).await;
}

#[tokio::test]
async fn only_verified_apply_from_the_active_implementation_dirties_the_read() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let core = host(&tmp.path().join("state"), false).await?;
    let mut events = listen(&core, "reader.show", "demo", "default").await?;
    let ticket = preview(
        &core,
        write(
            json!({"request":"fixture-body", "credential":"fixture-key", "account":"fixture-user"}),
        ),
    )
    .await?;
    core.service(&write(json!({"noop":true})), "peer", None)
        .await?;
    core.service(
        &Invoke::new("counter.stage", json!({})).app("demo"),
        "peer",
        None,
    )
    .await?;
    for case in [json!({"fail":true}), json!({"bad":true})] {
        assert!(core.service(&write(case), "peer", None).await.is_err());
    }
    silent(&mut events).await;
    core.confirm(&ticket, Origin::Cli).await?;
    event(&mut events, ServiceEvent::Invalidated).await;
    Ok(())
}

#[tokio::test]
async fn one_dirty_bit_per_listener_and_target_survives_cancelled_polling() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(&tmp.path().join("state"), false).await?;
    let mut fast = listen(&core, "reader.show", "demo", "default").await?;
    let mut slow = listen(&core, "reader.help", "demo", "default").await?;
    let mut app = listen(&core, "reader.show", "another", "default").await?;
    let mut instance = listen(&core, "reader.show", "demo", "second").await?;
    for _ in 0..10 {
        core.service(&write(json!({})), "peer", None).await?;
        event(&mut fast, ServiceEvent::Invalidated).await;
    }
    // An adapter can cancel its select branch while awaiting permission to
    // inspect the latest registry. The first wake-up must not consume it.
    let lock = core.registry.write().await;
    silent(&mut slow).await;
    drop(lock);
    event(&mut slow, ServiceEvent::Invalidated).await;
    silent(&mut app).await;
    silent(&mut instance).await;
    drop(fast);
    let mut fresh = listen(&core, "reader.show", "demo", "default").await?;
    silent(&mut fresh).await;
    core.service(&write(json!({})), "peer", None).await?;
    event(&mut fresh, ServiceEvent::Invalidated).await;
    event(&mut slow, ServiceEvent::Invalidated).await;
    Ok(())
}

#[tokio::test]
async fn replacing_a_provider_never_relays_a_previous_activations_dirty_bit() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let core = host(&tmp.path().join("state"), false).await?;
    let mut events = listen(&core, "reader.show", "demo", "default").await?;
    core.service(&write(json!({})), "peer", None).await?;
    for action in ["plugin.disable", "plugin.enable"] {
        apply(&core, Invoke::new(action, json!({"id":"primary"}))).await?;
    }
    event(&mut events, ServiceEvent::Ready).await;
    core.service(&write(json!({})), "peer", None).await?;
    event(&mut events, ServiceEvent::Invalidated).await;
    Ok(())
}

#[tokio::test]
async fn a_pending_hint_dies_with_its_private_grant() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let core = host(&tmp.path().join("state"), true).await?;
    let mut old = listen(&core, "reader.show", "demo", "default").await?;
    core.service(&write(json!({})), "peer", None).await?;
    let grant =
        |allow: Value| Invoke::new("plugin.authorize", json!({"id":"reader","allow":allow}));
    apply(&core, grant(json!([]))).await?;
    assert!(
        listen(&core, "reader.show", "demo", "default")
            .await
            .is_err()
    );
    apply(&core, grant(json!([READ]))).await?;
    assert_eq!(old.changed().await.unwrap_err().code, "forbidden");
    let mut fresh = listen(&core, "reader.show", "demo", "default").await?;
    silent(&mut fresh).await;
    drop(old);
    core.service(&write(json!({})), "peer", None).await?;
    event(&mut fresh, ServiceEvent::Invalidated).await;
    Ok(())
}
