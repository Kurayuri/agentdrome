use super::*;
use crate::{Grants, Store};
use agentdrome_contracts::{Binding, Capability, Effect, PluginSource};
#[cfg(unix)]
use std::fs;
use std::path::Path;

fn program(id: &str) -> (CatalogEntry, String) {
    let manifest = Manifest::new(id, "Example", "")
        .version("1.0.0")
        .capability(Capability::new("example.query", "Query", Effect::Read));
    program_with_manifest(manifest)
}

fn program_with_manifest(manifest: Manifest) -> (CatalogEntry, String) {
    let reply = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    let program = format!(
        "#!/bin/sh\nread request\n: > \"$AGENTDROME_HOME/ran\"\nprintf '%s\\n' '{reply}'\n"
    );
    let sha256 = hex::encode(Sha256::digest(program.as_bytes()));
    (
        CatalogEntry {
            source: "local".into(),
            index: "/index.json".into(),
            index_sha256: "1".repeat(64),
            file: "program".into(),
            size: program.len() as u64,
            actual_sha256: sha256.clone(),
            sha256,
            manifest,
        },
        program,
    )
}

async fn core(home: &Path, grants: Grants) -> std::sync::Arc<Core> {
    let store = Store::open(home).unwrap();
    let node = store.identity(None, Some("test")).unwrap();
    Core::open(store, node, vec![], grants).await.unwrap()
}

#[tokio::test]
async fn failed_legacy_registration_cannot_be_mistaken_for_an_empty_permission_set() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let store = Store::open(&home).unwrap();
    store
        .set(
            "registry",
            &json!({"installed":{"legacy":"a".repeat(64)},"disabled":[],"bindings":[]}),
        )
        .unwrap();
    let node = store.identity(None, Some("old")).unwrap();
    let host = Core::open(store, node, vec![], Grants::default())
        .await
        .unwrap();
    let (entry, _) = program("legacy");
    let plan = host.catalog_plan(&entry).await;
    assert_eq!(plan["reason"], "already_registered");
    assert_eq!(plan["current_status"], "failed");
    assert!(plan["current_version"].is_null());
    assert!(plan["permissions"]["previous"].is_null() && plan["requires"]["removed"].is_null());
}

#[tokio::test]
async fn review_checks_restricted_and_incomplete_capabilities_and_schema_refs() {
    let temp = tempfile::tempdir().unwrap();
    let grants = Grants::default()
        .builtin_only("owner", &["protected.query"])
        .global_group(&["pair.query", "pair.write"]);
    let core = core(&temp.path().join("state"), grants).await;
    let (mut entry, _) = program("fixture");
    for (id, reason) in [
        ("protected.query", "host_restricted"),
        ("pair.query", "incomplete_group"),
    ] {
        entry.manifest.capabilities[0].id = id.into();
        let plan = core.catalog_plan(&entry).await;
        assert_eq!(plan["reason"], reason);
        assert_eq!(plan["safe"], false);
    }
    let (mut entry, _) = program("fixture");
    for schema in [
        json!({"$ref":"file:///invalid"}),
        json!({"items":{"$dynamicRef":"https://example.invalid/schema"}}),
        json!({"type":"bogus"}),
    ] {
        entry.manifest.capabilities[0].input_schema = schema;
        assert!(check_manifest(&entry.manifest).is_err());
    }
    entry.manifest.capabilities[0].input_schema =
        json!({"$defs":{"item":{"type":"integer"}},"$ref":"#/$defs/item"});
    check_manifest(&entry.manifest).unwrap();
}

#[tokio::test]
async fn interactive_sources_can_be_selected_but_are_never_scheduled() {
    let temp = tempfile::tempdir().unwrap();
    let grants = Grants::default().interactive_only("manual", "example.refresh");
    let host = core(&temp.path().join("state"), grants).await;
    let mut registry = host.registry.write().await;
    for id in ["manual", "automatic"] {
        registry.plugins.insert(
            id.into(),
            crate::registry::Plugin::fixture(
                Manifest::new(id, "Example", "")
                    .app("one")
                    .capability(Capability::new(
                        "example.refresh",
                        "Sample",
                        Effect::Refresh,
                    )),
                PluginSource::Distribution,
            ),
        );
    }
    let req = Invoke::new("example.refresh", json!({})).app("one");
    registry.config.bindings.push(Binding {
        capability: req.capability.clone(),
        plugin: "manual".into(),
        app: req.app.clone(),
        instance: req.instance.clone(),
    });
    assert_eq!(registry.select(&req).unwrap().id(), "manual");
    drop(registry);
    assert!(host.applications(&req.capability).await.is_empty());
    assert_eq!(
        host.scheduled(&req, "manual").await.unwrap_err().code,
        "forbidden"
    );
    host.registry.write().await.config.bindings[0].plugin = "automatic".into();
    assert!(host.applications(&req.capability).await.contains("one"));
}

#[tokio::test]
async fn legacy_sibling_binding_pins_the_implementation_of_a_dependency() {
    let temp = tempfile::tempdir().unwrap();
    let grants = Grants::default().global_group(&["pair.query", "pair.write"]);
    let host = core(&temp.path().join("state"), grants).await;
    let (mut entry, _) = program("fixture");
    entry.manifest = entry.manifest.requires("pair.query");
    let mut registry = host.registry.write().await;
    for id in ["first", "second"] {
        let manifest = Manifest::new(id, "Example", "")
            .capability(Capability::new("pair.query", "Query", Effect::Read))
            .capability(Capability::new("pair.write", "Write", Effect::Write));
        registry.plugins.insert(
            id.into(),
            crate::registry::Plugin::fixture(manifest, PluginSource::Installed),
        );
    }
    // An older host had only pair.write when it recorded the user's choice.
    let binding = |capability: &str| Binding {
        capability: capability.into(),
        plugin: "first".into(),
        app: String::new(),
        instance: String::new(),
    };
    registry.config.bindings = vec![binding("pair.write"), binding("unrelated")];
    let request = Invoke::new("pair.query", Value::Null);
    assert_eq!(registry.select(&request).unwrap().id(), "first");
    let before = registry.review("node", &entry);
    registry.config.bindings[1].plugin = "second".into();
    assert_eq!(registry.review("node", &entry), before);
    registry.config.bindings[0].plugin = "second".into();
    assert_eq!(registry.select(&request).unwrap().id(), "second");
    let after = registry.review("node", &entry);
    assert_eq!(before["dependencies"], after["dependencies"]);
    assert_ne!(before["plan_sha256"], after["plan_sha256"]);
    assert_eq!(after["bindings"], json!([registry.config.bindings[0]]));
}

#[cfg(unix)]
#[tokio::test]
async fn injection_changes_invalidate_approval_and_must_match_the_executable() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let host = core(&home, Grants::default()).await;
    let manifest = Manifest::new("brief", "Brief", "")
        .requires("usage.read")
        .capability(Capability::new("brief.show", "Show", Effect::Read));
    let (mut entry, bytes) = program_with_manifest(manifest);
    let path = temp.path().join("program");
    fs::write(&path, bytes).unwrap();
    let optional = host.catalog_plan(&entry).await;
    entry.manifest.capabilities[0]
        .inject
        .push("usage.read".into());
    let required = host.catalog_plan(&entry).await;
    assert_eq!(optional["safe"], true);
    assert_eq!(required["safe"], true);
    assert_ne!(required["plan_sha256"], optional["plan_sha256"]);

    for (plan, expected, ran) in [
        (optional, "conflict", false),
        (required, "invalid_request", true),
    ] {
        let digest = plan["plan_sha256"].as_str().unwrap();
        let error = host
            .install_catalog(&entry, File::open(&path).unwrap(), digest)
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
        assert_eq!(home.join("ran").exists(), ran);
        assert!(host.registry.read().await.plugin("brief").is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn approved_descriptor_is_verified_copied_and_published_without_reopening_source() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let host = core(&home, Grants::default()).await;
    let other = core(&temp.path().join("other"), Grants::default()).await;
    let (entry, bytes) = program("fixture");
    let path = temp.path().join("file");
    fs::write(&path, &bytes).unwrap();
    let report = host.catalog_plan(&entry).await;
    assert!(report["safe"] == true && report["executed"] == false);
    let expect = report["plan_sha256"].as_str().unwrap();
    assert_ne!(other.catalog_plan(&entry).await["plan_sha256"], expect);
    let changed = File::open(&path).unwrap();
    fs::write(&path, bytes.replace("/ran", "/bad")).unwrap();
    let failure = host
        .install_catalog(&entry, changed, expect)
        .await
        .unwrap_err();
    assert_eq!(failure.code, "conflict");
    assert!(!home.join("bad").exists() && !home.join("ran").exists());
    fs::write(&path, &bytes).unwrap();
    let file = File::open(&path).unwrap();
    fs::rename(&path, temp.path().join("moved")).unwrap();
    fs::write(&path, bytes.replace("/ran", "/bad")).unwrap();
    let installed = host.install_catalog(&entry, file, expect).await.unwrap();
    assert_eq!(installed["installed"], true);
    assert!(home.join("ran").exists() && !home.join("bad").exists());
    assert_eq!(
        fs::read_to_string(crate::registry::release::installed(&home, &entry.sha256)).unwrap(),
        bytes
    );
    let repeat = host.catalog_plan(&entry).await;
    assert_eq!(repeat["reason"], "already_registered");
    assert_eq!(repeat["current_enabled"], false);
    assert_eq!(repeat["grants"], json!([]));
    assert!(
        host.install_catalog(&entry, File::open(path).unwrap(), expect)
            .await
            .is_err()
    );
    assert!(!home.join("bad").exists());
}
