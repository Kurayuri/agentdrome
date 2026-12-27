//! Use the raw process protocol so a cooperative SDK cannot hide a host-side
//! phase or authorization bug. All programs and records live in a test home.
use crate::{Bundled, Core, Grants, Store, StreamGuard, WebChange};
use agentdrome_contracts::{Capability, Effect, Invoke, Manifest};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, pin::pin, sync::Arc, time::Duration};
use tokio::sync::mpsc;

fn program(home: &Path, manifest: Manifest, script: &str) -> Bundled {
    let exe = home.join(&manifest.id);
    fs::write(
        &exe,
        format!("#!/bin/sh\nset -eu\nread -r request\n{script}\n"),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    Bundled::fixture(exe, manifest)
}

async fn fixture(home: &Path) -> Arc<Core> {
    let store = Store::open(home).unwrap();
    let node = store.identity(None, Some("fixture")).unwrap();
    let parent = program(
        home,
        Manifest::new("parent", "Parent", "")
            .capability(Capability::new("stream.read", "Read", Effect::Read))
            .capability(Capability::new("stream.write", "Write", Effect::Write))
            .requires("child.write")
            .requires("child.refresh")
            .requires("child.read"),
        r#"
echo '{"jsonrpc":"2.0","id":"w","method":"host.call","params":{"capability":"child.write","input":{}}}'
read -r write
echo '{"jsonrpc":"2.0","id":"b","method":"host.call_many","params":{"capability":"child.refresh","inputs":[{"n":1},{"n":2}],"timeout_s":5}}'
read -r batch
echo '{"jsonrpc":"2.0","id":"r","method":"host.call","params":{"capability":"child.read","input":{}}}'
read -r reply
printf '{"jsonrpc":"2.0","method":"host.emit","params":%s}\n' "$reply"
printf '{"jsonrpc":"2.0","id":1,"result":{"request":%s,"write":%s,"batch":%s}}\n' "$request" "$write" "$batch"
"#,
    );
    let child = program(
        home,
        Manifest::new("child", "Child", "")
            .capability(Capability::new("child.read", "Read", Effect::Read))
            .capability(Capability::new("child.write", "Write", Effect::Write))
            .capability(Capability::new("child.refresh", "Refresh", Effect::Refresh)),
        r#"
case "$request" in
    *'"capability":"child.read"'*) echo read ;;
    *'"capability":"child.write"'*) echo write ;;
    *'"capability":"child.refresh"'*) echo refresh ;;
    *) exit 1 ;;
esac >> "$AGENTDROME_HOME/entered"
printf '{"jsonrpc":"2.0","id":1,"result":%s}\n' "$request"
"#,
    );
    let grants = Grants::default()
        .allow("parent", "child.write")
        .allow("parent", "child.refresh")
        .parallel_refresh("parent", "child.refresh", 2);
    Core::open(store, node, vec![parent, child], grants)
        .await
        .unwrap()
}

fn request(name: &str) -> Invoke {
    let mut req = Invoke::new(name, json!({})).app("demo");
    req.instance = "two".into();
    req
}

#[tokio::test]
async fn read_stream_cannot_use_granted_writes_or_batches_but_can_emit_a_read() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let core = fixture(&home).await;
    let (tx, mut rx) = mpsc::channel(1);
    let result = core
        .service(&request("stream.read"), "peer", Some(tx))
        .await
        .unwrap();
    assert_eq!(result["request"]["params"]["phase"], "query");
    for (key, id) in [("write", "w"), ("batch", "b")] {
        assert_eq!(result[key]["id"], id);
        assert_eq!(result[key]["error"]["code"], -32001);
    }
    let event = rx.recv().await.unwrap();
    assert_eq!(event["id"], "r");
    let child = &event["result"]["params"];
    assert_eq!(child["phase"], "query");
    assert_eq!(child["node"], "peer");
    assert_eq!(child["local_node"], core.node.id);
    assert_eq!(child["app"], "demo");
    assert_eq!(child["instance"], "two");
    assert!(rx.recv().await.is_none());
    assert_eq!(fs::read_to_string(home.join("entered")).unwrap(), "read\n");

    // The exact same parent, callbacks and grants work from an admitted write.
    let (tx, mut rx) = mpsc::channel(1);
    let result = core
        .service(&request("stream.write"), "peer", Some(tx))
        .await
        .unwrap();
    assert_eq!(result["write"]["result"]["params"]["phase"], "apply");
    let rows = result["batch"]["result"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["value"]["params"]["phase"], "apply");
        assert_eq!(row["value"]["params"]["input"]["n"], index + 1);
    }
    assert_eq!(
        rx.recv().await.unwrap()["result"]["params"]["phase"],
        "query"
    );
}

async fn buffered(core: &Core) -> (StreamGuard, Value) {
    let (tx, mut rx) = mpsc::channel(1);
    let mut guard = None;
    core.stream_guarded(&request("stream.read"), "peer", tx, |_, _, _, _, issued| {
        guard = Some(issued);
        Ok(())
    })
    .await
    .unwrap();
    (guard.unwrap(), rx.recv().await.unwrap())
}

#[tokio::test]
async fn a_buffered_event_is_withheld_when_its_child_is_disabled_under_backpressure() {
    let temp = tempfile::tempdir().unwrap();
    let core = fixture(&temp.path().join("state")).await;
    let (guard, frame) = buffered(&core).await;
    let (tx, mut rx) = mpsc::channel(1);
    tx.send(json!("prior")).await.unwrap();
    let mut publish = pin!(guard.publish(&tx, frame.clone()));
    assert!(futures_util::poll!(&mut publish).is_pending());
    let change = |enabled| WebChange::Enabled {
        id: "child".into(),
        enabled,
    };
    let plan = core
        .web_change(change(false), None, || Ok(()))
        .await
        .unwrap();
    guard.check().unwrap();
    core.web_change(change(false), Some(&plan), || Ok(()))
        .await
        .unwrap();
    let failure = tokio::time::timeout(Duration::from_secs(2), publish)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code, "forbidden");
    assert_eq!(rx.recv().await.unwrap(), "prior");
    let plan = core
        .web_change(change(true), None, || Ok(()))
        .await
        .unwrap();
    core.web_change(change(true), Some(&plan), || Ok(()))
        .await
        .unwrap();
    assert_eq!(
        guard.publish(&tx, frame.clone()).await.unwrap_err().code,
        "forbidden"
    );
    assert!(rx.try_recv().is_err());
    let (fresh, new_frame) = buffered(&core).await;
    fresh.publish(&tx, new_frame.clone()).await.unwrap();
    assert_eq!(rx.recv().await.unwrap(), new_frame);
}
