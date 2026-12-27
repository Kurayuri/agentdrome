use super::*;
use crate::{Bundled, Core, Store};
use std::sync::Arc;
use tempfile::TempDir;

async fn host() -> (TempDir, Arc<Core>) {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let node = store.identity(None, Some("fixture")).unwrap();
    let mut programs = Vec::new();
    for manifest in [
        provider("primary", "read"),
        provider("alternative", "read"),
        consumer("viewer", "show", "read").capability(read("help")),
        provider("hidden", "off-target")
            .app("other-app")
            .instance("other-instance"),
    ] {
        let script = temp.path().join(&manifest.id);
        crate::process::fixture::executable(
            &script,
            "#!/bin/sh\n: > \"$AGENTDROME_HOME/executed\"\nexit 13\n",
        )
        .unwrap();
        programs.push(Bundled::fixture(script, manifest));
    }
    let core = Core::open(store, node, programs, Grants::default())
        .await
        .unwrap();
    (temp, core)
}

fn route(id: &str, remove: bool) -> WebChange {
    WebChange::Binding {
        target: bind(id, "read", "app", "secondary"),
        scope: Scope::Target,
        remove,
    }
}

#[tokio::test]
async fn program_free_preview_and_stale_or_edited_confirmations_leave_no_writes() {
    let (_temp, core) = host().await;
    let before: Option<Value> = core.store().get("registry").unwrap();
    let lease = core.registry.read().await.lease("primary");
    let old = core
        .web_change(route("primary", false), None, || Ok(()))
        .await
        .unwrap();
    assert_eq!(old["impact"]["summary"]["resume"], 2);
    assert!(!old["impact"].to_string().contains("other-app"));
    let mut edited = old.clone();
    edited["impact"]["changes"] = json!([]);
    assert!(
        core.web_change(route("primary", false), Some(&edited), || Ok(()))
            .await
            .is_err()
    );
    assert_eq!(before, core.store().get::<Value>("registry").unwrap());
    assert_eq!(core.generation().await, old["generation"]);
    lease.check().unwrap();
    let other = core
        .web_change(route("alternative", false), None, || Ok(()))
        .await
        .unwrap();
    core.web_change(route("alternative", false), Some(&other), || Ok(()))
        .await
        .unwrap();
    assert!(
        core.web_change(route("primary", false), Some(&old), || Ok(()))
            .await
            .is_err()
    );
    let fresh = core
        .web_change(route("primary", false), None, || Ok(()))
        .await
        .unwrap();
    assert_eq!(fresh["impact"]["summary"]["switch"], 2);
    let removing = core
        .web_change(route("alternative", true), None, || Ok(()))
        .await
        .unwrap();
    assert_eq!(removing["impact"]["summary"]["pause"], 2);
    assert_eq!(row(&removing["impact"], "show")["reason"], "ambiguous");
    let pause = WebChange::Enabled {
        id: "alternative".into(),
        enabled: false,
    };
    let disabled = core.web_change(pause, None, || Ok(())).await.unwrap();
    assert!(
        disabled["impact"]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["capability"] == "show"
                && v["instance"] == "secondary"
                && v["kind"] == "pause")
    );
    assert!(!core.store().home().join("executed").exists());
    lease.check().unwrap();
}
