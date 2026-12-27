//! Exercise publication between selection and a real v1 process launch.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_pinned_root_survives_an_unrelated_application_change() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let mut binding = target("second", "default");
    binding.app = "elsewhere".into();
    let ticket = preview(&core, Invoke::new("plugin.bind", json!(binding))).await?;
    let (started, waiting) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let peer = core.clone();
    let task = tokio::spawn(async move {
        let req = Invoke::new("data.query", json!({})).app("demo");
        peer.service_checked(&req, &peer.node.id, None, move |_| {
            started.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(())
        })
        .await
    });
    waiting.await?;
    core.confirm(&ticket, Origin::Cli).await?;
    release.send(())?;
    assert_eq!(task.await??, "first");
    Ok(())
}

#[tokio::test]
async fn a_late_optional_callback_must_still_have_its_transitive_providers() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = &temp.path().join("state");
    let store = Store::open(home)?;
    let node = store.identity(None, Some("test"))?;
    let mut plugins = vec![];
    for provider in ["first", "second"] {
        plugins.push(program(
            home,
            Manifest::new(provider, provider, "").capability(Capability::new(
                "data.query",
                "Data",
                Effect::Read,
            )),
            r#"echo '{"jsonrpc":"2.0","id":1,"result":true}'"#,
        ));
    }
    // Changing data.query does not change late.read's direct provider
    // or its edge to middle.read. Only the full projection detects it.
    for (id, read, dependency) in [
        ("middle", "middle.read", "data.query"),
        ("late", "late.read", "middle.read"),
    ] {
        plugins.push(program(
            home,
            Manifest::new(id, id, "")
                .requires(dependency)
                .capability(Capability::new(read, read, Effect::Read).inject(dependency)),
            r#"echo launched >> "$AGENTDROME_HOME/child"
echo '{"jsonrpc":"2.0","id":1,"result":"late"}'"#,
        ));
    }
    plugins.push(program(
        home,
        Manifest::new("parent", "Parent", "")
            .requires("late.read")
            .capability(Capability::new("parent.read", "Read", Effect::Read)),
        r#"echo ready > "$AGENTDROME_HOME/started"
while [ ! -f "$AGENTDROME_HOME/release" ]; do /bin/sleep 0.01; done
echo '{"jsonrpc":"2.0","id":2,"method":"host.call","params":{"capability":"late.read","input":{}}}'
read -r reply
printf '{"jsonrpc":"2.0","id":1,"result":%s}\n' "$reply""#,
    ));
    let core = Core::open(store, node, plugins, Grants::default()).await?;
    apply(
        &core,
        Invoke::new("plugin.bind", json!(target("first", "default"))),
    )
    .await?;
    let copy = core.clone();
    let run = tokio::spawn(async move { query(&copy, "parent.read", "default", false).await });
    timeout(Duration::from_secs(3), async {
        while !home.join("started").exists() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    apply(
        &core,
        Invoke::new("plugin.unbind", json!(target("first", "default"))),
    )
    .await?;
    let direct = query(&core, "late.read", "default", false)
        .await
        .unwrap_err();
    assert_eq!(direct.code, "unavailable");
    fs::write(home.join("release"), "")?;
    let reply = run.await??;
    assert!(reply.get("error").is_some(), "{reply}");
    assert!(!home.join("child").exists());
    Ok(())
}

async fn resource(core: &Core, id: &str, instance: &str) -> Outcome<crate::ServiceResources> {
    let mut request = Invoke::new("data.query", json!({})).app("demo");
    request.instance = instance.to_owned();
    let report = core
        .explain_resolution(json!({
            "capability":"data.query","app":"demo","instance":instance,"version":1
        }))
        .await?;
    let generation = report["state"]["generation"].as_u64().unwrap();
    core.service_resources(&request, id, generation).await
}

#[tokio::test]
async fn an_unobserved_cleanup_error_blocks_only_its_address_until_a_fresh_stop()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let handle = resource(&core, "first", "default").await?;
    let (closed, observer) = tokio::sync::oneshot::channel();
    handle.release("broken", move || {
        closed.send(()).unwrap();
        Err(Fault::new("private", "private cleanup details"))
    })?;
    apply(&core, Invoke::new("plugin.disable", json!({"id":"first"}))).await?;
    observer.await?;
    apply(&core, Invoke::new("plugin.enable", json!({"id":"first"}))).await?;
    let error = resource(&core, "first", "default").await.err().unwrap();
    assert_eq!(error.code, "cleanup_failed");
    assert!(!error.message.contains("private"));
    let other = resource(&core, "first", "other").await?;
    apply(
        &core,
        Invoke::new("plugin.bind", json!(target("second", "default"))),
    )
    .await?;
    assert_eq!(
        resource(&core, "second", "default")
            .await
            .err()
            .unwrap()
            .code,
        "cleanup_failed"
    );
    apply(&core, Invoke::new("plugin.disable", json!({"id":"second"}))).await?;
    apply(
        &core,
        Invoke::new("plugin.bind", json!(target("first", "default"))),
    )
    .await?;
    assert_eq!(
        resource(&core, "first", "default")
            .await
            .err()
            .unwrap()
            .code,
        "cleanup_failed"
    );
    apply(&core, Invoke::new("plugin.enable", json!({"id":"second"}))).await?;
    assert!(resource(&core, "first", "default").await?.active());
    assert!(other.active());
    Ok(())
}

#[tokio::test]
async fn stopping_during_cleanup_does_not_clear_a_later_failure() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let core = open(&temp.path().join("state")).await?;
    let handle = resource(&core, "first", "default").await?;
    let (started, closing) = tokio::sync::oneshot::channel();
    let (finish, waiting) = tokio::sync::oneshot::channel();
    handle.release_async("delayed", move || async move {
        started.send(()).unwrap();
        waiting.await.unwrap();
        Err(Fault::new("private", "details"))
    })?;
    let toggle = |action| apply(&core, Invoke::new(action, json!({"id":"first"})));
    toggle("plugin.disable").await?;
    timeout(Duration::from_secs(2), closing).await??;
    for action in ["plugin.enable", "plugin.disable", "plugin.enable"] {
        toggle(action).await?;
    }
    let req = Invoke::new("data.query", json!({})).app("demo");
    let snapshot = core.registry.pin().await;
    let key = ServiceKey::for_request(&core.node.id, &req, "first", 1);
    let generation = core.lifecycle.observe(&snapshot, &core.grants, &key);
    let mut attempt = pin!(core.service_resources(&req, "first", generation));
    assert!(futures_util::poll!(&mut attempt).is_pending());
    finish.send(()).unwrap();
    assert_eq!(attempt.await.err().unwrap().code, "cleanup_failed");
    assert_eq!(
        resource(&core, "first", "default")
            .await
            .err()
            .unwrap()
            .code,
        "cleanup_failed"
    );
    toggle("plugin.disable").await?;
    toggle("plugin.enable").await?;
    assert!(resource(&core, "first", "default").await?.active());
    Ok(())
}
