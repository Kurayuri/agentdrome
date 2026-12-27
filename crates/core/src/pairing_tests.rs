//! The owning host must re-evaluate the queue destination even when a
//! service request or a preview waited through an entire unpair/re-pair.
use super::*;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn pending_writes_and_acknowledgements_cannot_cross_a_pairing_change() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let state = home.path().join("home");
    let script = home.path().join("receipt");
    let manifest = Manifest::new("fixture", "Fixture", "").capability(Capability::new(
        "example.write",
        "Write",
        Effect::Write,
    ));
    let description = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
IFS= read -r request
case "$request" in
  *'"method":"manifest"'*) printf '%s\n' '{description}' ;;
  *) printf '%s\n' "$request" >> "$AGENTDROME_HOME/calls"
     printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"ok":true}}}}' ;;
esac
"#
        ),
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
    let store = Store::open(&state)?;
    let node = store.identity(Some(Role::Node), Some("fixture"))?;
    let host = Core::open(
        store,
        node,
        vec![crate::Bundled::fixture(script, manifest)],
        Grants::default(),
    )
    .await?;
    let request = Invoke::new("example.write", json!({}));
    host.pin_hub("first".into())?;
    assert!(host.pin_hub("second".into()).is_err());
    let preview = host.invoke(request.clone(), Origin::Remote).await?;
    let id = preview.operation_id.unwrap();
    let lock = host.mutation.write().await;
    let queued = host.service_for_hub(&request, "first");
    tokio::pin!(queued);
    assert!(futures_util::poll!(&mut queued).is_pending());
    host.replace_hub(Some("second".into()))?;
    drop(lock);
    assert_eq!(queued.await.unwrap_err().code, "offline");
    host.service_for_hub(&request, "second").await?;
    host.replace_hub(None)?;
    assert_eq!(
        host.service_for_hub(&request, "second")
            .await
            .unwrap_err()
            .code,
        "offline"
    );
    host.replace_hub(Some("first".into()))?;
    assert!(matches!(
        host.confirm(&id, Origin::Remote).await,
        Err(fault) if fault.code == "conflict"
    ));
    let calls = fs::read_to_string(state.join("calls"))?;
    let sent = calls
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["params"]["phase"], "preview");
    assert_eq!(sent[0]["params"]["hub_id"], "first");
    assert_eq!(sent[1]["params"]["phase"], "apply");
    assert_eq!(sent[1]["params"]["hub_id"], "second");
    Ok(())
}
