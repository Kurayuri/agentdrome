use super::*;
use serde_json::json;

fn binding(capability: &str, plugin: &str, app: &str) -> Binding {
    Binding {
        capability: capability.into(),
        plugin: plugin.into(),
        app: app.into(),
        instance: String::new(),
    }
}

#[tokio::test]
async fn overlapping_policies_cannot_create_multiple_owners() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    for policy in [
        Grants::default()
            .group(&["first", "second"])
            .global_group(&["second", "third"]),
        Grants::default()
            .own("ledger", &["read"])
            .application_group(&["read"]),
    ] {
        assert!(Registry::load(&store, vec![], &policy).await.is_err());
    }
}

#[tokio::test]
async fn preview_replaces_all_legacy_scopes_before_global_reads_resume() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default().global_group(&["list", "edit"]);
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    let manifest = Manifest::new("catalog", "Catalog", "")
        .capability(Capability::new("list", "List", Effect::Read))
        .capability(Capability::new("edit", "Edit", Effect::Write));
    registry.plugins.insert(
        "catalog".into(),
        Plugin {
            info: PluginInfo {
                manifest,
                builtin: false,
                enabled: true,
                status: "ready".into(),
                error: None,
                grants: vec![],
                missing_grants: vec![],
            },
            exe: PathBuf::new(),
        },
    );
    let old = vec![
        binding("list", "previous", "one"),
        binding("edit", "other", "two"),
    ];
    registry.config.bindings = old.clone();
    let bind = Invoke::new(
        "plugin.bind",
        json!({"capability":"list","plugin":"catalog"}),
    );
    let preview = registry.manage(&store, &bind, false).unwrap();
    assert_eq!(preview["replaced"], json!(old));
    assert_eq!(registry.config.bindings, old);
    for app in ["", "one", "two", "three"] {
        assert!(
            registry
                .select(&Invoke::new("list", json!({})).app(app))
                .is_err()
        );
    }
    assert_eq!(registry.manage(&store, &bind, true).unwrap(), preview);
    let stored: Settings = store.get("registry").unwrap().unwrap();
    assert_eq!(json!(stored.bindings), preview["bindings"]);
    for id in ["list", "edit"] {
        assert_eq!(
            registry
                .select(&Invoke::new(id, json!({})).app("one"))
                .unwrap()
                .id(),
            "catalog"
        );
    }
}

#[tokio::test]
async fn new_members_follow_the_most_specific_owner_and_conflicts_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default().group(&["first", "next", "added"]);
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    registry.config.bindings = vec![
        binding("first", "generic", ""),
        binding("next", "scoped", "one"),
    ];
    let added = Invoke::new("added", json!({})).app("one");
    let group = registry.group(&added.capability);
    assert_eq!(registry.owner(&added, group).unwrap(), Some("scoped"));
    registry
        .config
        .bindings
        .push(binding("first", "different", "one"));
    assert_eq!(
        registry.owner(&added, group).unwrap_err().code,
        "unavailable"
    );
    assert_eq!(
        registry.owner(&added.app("two"), group).unwrap(),
        Some("generic")
    );
}
