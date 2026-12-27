use super::*;
use serde_json::json;
#[cfg(target_os = "linux")]
pub(crate) mod scripts;

mod builtins {
    mod legacy;
    mod resources;
    use super::*;
    use crate::{Core, Origin};
    use serde_json::Value;

    fn manifest() -> Manifest {
        Manifest::new("linked", "Linked", "")
            .app("demo")
            .instance("default")
            .capability(
                Capability::new("probe.read", "Read", Effect::Read)
                    .visibility(Visibility::Local)
                    .input(json!({"type":"object","required":["action"]}))
                    .output(json!({"type":"object","required":["node"]})),
            )
            .capability(
                Capability::new("probe.internal", "Private", Effect::Read)
                    .visibility(Visibility::Private),
            )
    }

    fn compute(call: &Call) -> Outcome<Value> {
        match call.input["action"].as_str() {
            Some("panic") => panic!("internal fixture detail"),
            Some("wrong") => Ok(Value::Null),
            _ => Ok(json!({"node":call.node,"phase":call.phase,"instance":call.instance})),
        }
    }

    fn release() -> Vec<Bundled> {
        vec![Bundled::builtin(manifest(), compute).unwrap()]
    }

    fn request(action: &str) -> Invoke {
        Invoke::new("probe.read", json!({"action":action})).app("demo")
    }

    #[test]
    fn only_a_linked_independent_query_can_obtain_a_builtin_backend() {
        for invalid in [
            manifest().permission("filesystem"),
            manifest().requires("other.read"),
            manifest().capability(Capability::new("extra", "Write", Effect::Write)),
            manifest().capability(Capability::new("extra", "Refresh", Effect::Refresh)),
            manifest().capability(Capability::new("probe.read", "Duplicate", Effect::Read)),
        ] {
            assert!(Bundled::builtin(invalid, compute).is_err());
        }
        let program = release().pop().unwrap().program;
        assert!(program.verify(PluginSource::Installed).is_err());
        assert!(matches!(
            program.verify(PluginSource::Distribution),
            Ok(Verified::Builtin(_))
        ));
    }

    #[tokio::test]
    async fn core_enforces_scope_visibility_schema_and_audits_builtin_management()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("state");
        let store = Store::open(&home)?;
        let node = store.identity(None, Some("fixture"))?;
        let host = Core::open(store, node, release(), Grants::default()).await?;
        let info = host.snapshot(vec![]).await.plugins.pop().unwrap();
        assert_eq!(info.source, Some(PluginSource::Distribution));
        assert_eq!(info.execution, Some(ExecutionKind::Builtin));
        assert!(info.builtin && info.enabled && info.grants.is_empty());
        let mut wrong = request("panic");
        wrong.instance = "elsewhere".into();
        let mut mismatch = request("panic");
        mismatch.expected_plugin = Some("another".into());
        for denied in [wrong, mismatch, request("panic").app("other")] {
            assert!(host.invoke(denied, Origin::Local).await.is_err());
        }
        let private = Invoke::new("probe.internal", json!({})).app("demo");
        for (req, from) in [
            (request("panic"), Origin::Remote),
            (private.clone(), Origin::Cli),
        ] {
            assert_eq!(
                host.invoke(req, from).await.err().unwrap().code,
                "forbidden"
            );
        }
        host.builtin_query(&private, "linked", host.generation().await)
            .await?;
        let bad = Invoke::new("probe.read", json!({})).app("demo");
        assert_eq!(
            host.invoke(bad, Origin::Local).await.err().unwrap().code,
            "invalid_request"
        );
        assert_eq!(
            host.invoke(request("wrong"), Origin::Local)
                .await
                .err()
                .unwrap()
                .code,
            "plugin_protocol"
        );
        let value = host.invoke(request("normal"), Origin::Local).await?.result;
        assert_eq!(
            value,
            json!({"node":host.node.id,"phase":"query","instance":"default"})
        );
        assert!(!home.join("data/linked").exists());
        assert!(host.store.audit()?.is_empty());

        let change = Invoke::new("plugin.disable", json!({"id":"linked"}));
        assert!(host.invoke(change.clone(), Origin::Remote).await.is_err());
        let preview = host
            .invoke(change, Origin::Cli)
            .await?
            .operation_id
            .unwrap();
        assert!(host.confirm(&preview, Origin::Local).await.is_err());
        host.confirm(&preview, Origin::Cli).await?;
        assert!(host.invoke(request("normal"), Origin::Cli).await.is_err());
        let audit = host.store.audit()?;
        assert_eq!(
            audit
                .iter()
                .map(|row| row.status.as_str())
                .collect::<Vec<_>>(),
            ["ok", "started", "preview"]
        );
        assert!(audit[0].operation.is_some());
        assert!(audit.iter().all(|row| row.operation == audit[0].operation
            && row.capability == "plugin.disable"
            && row.plugin == "host"
            && row.message.is_empty()));
        drop(host);
        let store = Store::open(&home)?;
        let restored = Registry::load(&store, release(), &Grants::default()).await?;
        assert_eq!(restored.plugin("linked")?.info.status, "disabled");
        Ok(())
    }

    #[tokio::test]
    async fn faults_survive_repeated_enable_and_draft_previews_but_not_reactivation()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(&temp.path().join("state"))?;
        let node = store.identity(None, Some("fixture"))?;
        let host = Core::open(store, node, release(), Grants::default()).await?;
        let error = host
            .invoke(request("panic"), Origin::Local)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, "plugin_unavailable");
        assert!(!error.message.contains("internal fixture detail"));
        let check = |r: &Registry| r.verify_service(r.plugin("linked")?, "probe.read");
        let old = host.registry.pin().await;
        old.verify_service(old.plugin("linked")?, "probe.internal")?;
        let mut registry = host.registry.write().await;
        let enable = Invoke::new("plugin.enable", json!({"id":"linked"}));
        let disable = Invoke::new("plugin.disable", json!({"id":"linked"}));
        let bind = Invoke::new(
            "plugin.bind",
            json!(binding("probe.read", "linked", "demo")),
        );
        assert_eq!(
            registry.manage(&host.store, &bind, false).unwrap_err().code,
            "plugin_unavailable",
        );
        registry.manage(&host.store, &enable, true)?;
        assert!(check(&registry).is_err());
        registry.manage(&host.store, &disable, true)?;
        registry.manage(&host.store, &enable, false)?;
        assert!(check(&registry).is_err());
        let mut draft = registry.clone();
        draft.config.disabled.remove("linked");
        let plugin = draft.plugins.get_mut("linked").unwrap();
        plugin.info.enabled = true;
        plugin.info.status = "ready".into();
        registry.publish_binding(&host.store, draft)?;
        check(&registry)?;
        drop(registry);
        host.invoke(request("normal"), Origin::Local).await?;
        assert!(host.invoke(request("panic"), Origin::Local).await.is_err());
        let mut registry = host.registry.write().await;
        registry.manage(&host.store, &disable, true)?;
        registry.manage(&host.store, &enable, true)?;
        check(&registry)?;
        registry.manage(&host.store, &bind, false)?;
        assert!(check(&old).is_err());
        Ok(())
    }
}

#[test]
fn injection_is_a_per_capability_subset_of_declared_dependencies() {
    let manifest = Manifest::new("brief", "Brief", "")
        .requires("usage.read")
        .requires("meter.read")
        .capability(Capability::new("brief.show", "Show", Effect::Read).inject("usage.read"))
        .capability(Capability::new("brief.help", "Help", Effect::Read))
        .capability(Capability::new("brief.report", "Report", Effect::Read).inject("usage.read"));
    // The target providers need not be installed when a consumer is registered.
    Registry::default().compatible(&manifest).unwrap();
    check_manifest(&manifest).unwrap();
    for dependencies in [
        vec!["undeclared.private"],
        vec!["usage.read", "usage.read"],
        vec!["usage.read", "meter.read", "meter.read"],
    ] {
        let mut invalid = manifest.clone();
        invalid.capabilities[0].inject = dependencies.into_iter().map(String::from).collect();
        for err in [verify(&invalid), check_manifest(&invalid)] {
            let err = err.unwrap_err();
            assert_eq!(err.code, "invalid_request");
            assert!(!err.message.contains("undeclared.private"));
        }
    }
    let invalid = manifest.clone().requires("../invalid");
    assert!(verify(&invalid).is_err());
    // Keep the catalog's stricter rule for duplicate declarations.
    let repeated = manifest.requires("meter.read");
    verify(&repeated).unwrap();
    assert!(check_manifest(&repeated).is_err());
}

#[test]
fn wide_manifests_validate_the_last_injection() {
    let mut manifest = Manifest::new("wide", "Wide", "");
    manifest.requires = (0..1024).map(|i| format!("dep.{i}")).collect();
    for i in 0..256 {
        let mut capability = Capability::new(format!("wide.{i}"), "Read", Effect::Read);
        capability.inject = manifest.requires.iter().rev().take(64).cloned().collect();
        manifest.capabilities.push(capability);
    }
    verify(&manifest).unwrap();
    let last = manifest.capabilities.last_mut().unwrap();
    assert_eq!(last.inject[0], "dep.1023");
    *last.inject.last_mut().unwrap() = "dep.1024".into();
    assert!(verify(&manifest).is_err());
}

#[test]
fn navigation_entries_cannot_promote_unrelated_or_private_actions() {
    use agentdrome_contracts::{Capability, Effect, NavigationEntry, Visibility};
    let entry = NavigationEntry::new("show", "Show", "data", "list", 1, &["demo.read"]);
    let m = Manifest::new("demo", "Demo", "")
        .capability(Capability::new("demo.read", "Read", Effect::Read))
        .capability(
            Capability::new("demo.secret", "Secret", Effect::Read).visibility(Visibility::Private),
        )
        .navigation(entry.clone());
    verify(&m).unwrap();
    assert!(verify(&m.clone().navigation(entry)).is_err());
    for cap in ["unknown.read", "demo.secret"] {
        let mut invalid = m.clone();
        invalid.navigation[0].capabilities.push(cap.into());
        assert!(verify(&invalid).is_err());
    }
}

#[test]
fn plugin_groups_remain_unambiguous_after_public_projection() {
    let mut first = NavigationEntry::new("first", "First", "custom", "chart", 10, &["demo.read"]);
    first.group_label = Some("Shared".into());
    let mut second = first.clone();
    second.id = "second".into();
    let base = Manifest::new("demo", "Demo", "")
        .capability(Capability::new("demo.read", "Read", Effect::Read))
        .navigation(first);
    verify(&base.clone().navigation(second.clone())).unwrap();
    second.group_label = Some("Different".into());
    assert!(verify(&base.clone().navigation(second.clone())).is_err());
    second.group_label = None;
    assert!(verify(&base.navigation(second)).is_err());
}

fn binding(capability: &str, plugin: &str, app: &str) -> Binding {
    Binding {
        capability: capability.into(),
        plugin: plugin.into(),
        app: app.into(),
        instance: String::new(),
    }
}

#[tokio::test]
async fn application_defaults_preserve_explicit_wildcard_and_removed_bindings() {
    const PAIR: &[&str] = &["list", "pick"];
    let policy = Grants::default()
        .application_group(PAIR)
        .default_application_group("initial", PAIR, "first")
        .default_application_group("initial", PAIR, "second");
    for app in ["first", ""] {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("state")).unwrap();
        let old = Settings {
            bindings: vec![binding("pick", "external", app)],
            ..Default::default()
        };
        store.set("registry", &old).unwrap();
        let registry = Registry::load(&store, vec![], &policy).await.unwrap();
        let owner = |app: &str| {
            registry
                .owner(
                    &Invoke::new("list", json!({})).app(app),
                    registry.group("list"),
                )
                .unwrap()
        };
        assert_eq!(owner("first"), Some("external"));
        assert_eq!(
            owner("second"),
            Some(if app.is_empty() {
                "external"
            } else {
                "initial"
            })
        );
        let mut saved: Settings = store.get("registry").unwrap().unwrap();
        assert_eq!(saved.bindings.len(), if app.is_empty() { 1 } else { 3 });
        saved.bindings.clear();
        store.set("registry", &saved).unwrap();
        let reopened = Registry::load(&store, vec![], &policy).await.unwrap();
        assert!(reopened.config.bindings.is_empty());
    }
}

#[tokio::test]
async fn reject_duplicate_or_mis_scoped_application_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    for policy in [
        Grants::default()
            .global_group(&["pick"])
            .default_application_group("first", &["pick"], "one"),
        Grants::default()
            .application_group(&["pick"])
            .default_application_group("first", &["pick"], ""),
        Grants::default()
            .application_group(&["pick"])
            .default_application_group("first", &["pick"], "one")
            .default_application_group("other", &["pick"], "one"),
    ] {
        assert!(Registry::load(&store, vec![], &policy).await.is_err());
    }
}

#[tokio::test]
async fn admission_requires_the_original_builtin_and_an_explicit_binding() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default().builtin_only("authorizer", &["check", "list"]);
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    let request = Invoke::new("check", json!({})).app("sample");
    let example = |name: &str, builtin| {
        Plugin::fixture(
            Manifest::new(name, "Example", "").capability(Capability::new(
                "check",
                "Check",
                Effect::Read,
            )),
            if builtin {
                PluginSource::Distribution
            } else {
                PluginSource::Installed
            },
        )
    };
    registry
        .plugins
        .insert("authorizer".into(), example("authorizer", true));
    assert!(registry.select(&request).is_ok());
    assert_eq!(
        registry
            .dependency_providers("check")
            .map(Plugin::id)
            .collect::<Vec<_>>(),
        ["authorizer"]
    );
    registry
        .plugins
        .insert("authorizer".into(), example("authorizer", false));
    assert!(registry.select(&request).is_err());
    assert!(registry.dependency_providers("check").next().is_none());
    registry
        .plugins
        .insert("authorizer".into(), example("authorizer", true));
    registry.config.bindings.clear();
    assert!(registry.select(&request).is_err());
    store.set("registry", &registry.config).unwrap();
    let reopened = Registry::load(&store, vec![], &policy).await.unwrap();
    assert!(reopened.config.bindings.is_empty());
    let mut old = Settings::default();
    old.bindings.push(binding("check", "old", "sample"));
    store.set("registry", &old).unwrap();
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    registry.plugins.insert("old".into(), example("old", false));
    assert_eq!(registry.config.bindings, old.bindings);
    assert!(registry.select(&request).is_err());
    let unbind = Invoke::new("plugin.unbind", json!(old.bindings[0]));
    registry.manage(&store, &unbind, true).unwrap();
    assert!(registry.config.bindings.is_empty());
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

// Successful external bindings require real, independently verified bytes.
// The fixture is never executed by these registry-only planning tests.
fn pin_for_binding(registry: &mut Registry, store: &Store, id: &str) {
    let exe = store.home().join(id);
    fs::write(&exe, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let sha256 = digest(&exe).unwrap();
    registry.config.installed.insert(id.into(), sha256.clone());
    registry.plugins.get_mut(id).unwrap().program = Program::ProcessV1 { exe, sha256 };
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
        Plugin::fixture(manifest, PluginSource::Installed),
    );
    pin_for_binding(&mut registry, &store, "catalog");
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

#[tokio::test]
async fn added_stateful_members_follow_the_existing_owner_only_within_their_family() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let old = Settings {
        bindings: vec![
            binding("read", "external", ""),
            binding("write", "external", ""),
            binding("another", "bundled", ""),
        ],
        ..Default::default()
    };
    store.set("registry", &old).unwrap();
    let policy = Grants::default()
        .own("bundled", &["read", "write", "added"])
        .own("bundled", &["another", "separate"]);
    for _ in 0..2 {
        let registry = Registry::load(&store, vec![], &policy).await.unwrap();
        assert!(registry.owns_group("external", &["read", "write", "added"]));
        assert!(registry.owns_group("bundled", &["another", "separate"]));
        // Even if external cannot currently serve the new member, an
        // unavailable operation is safer than writing to an obsolete store.
        let request = Invoke::new("added", json!({}));
        assert_eq!(registry.owner(&request, None).unwrap(), Some("external"));
        let saved: Settings = store.get("registry").unwrap().unwrap();
        assert_eq!(saved.bindings.len(), 5);
        assert!(saved.bindings.contains(&binding("added", "external", "")));
        assert!(saved.bindings.contains(&binding("separate", "bundled", "")));
    }
}

#[tokio::test]
async fn contradictory_stateful_owners_do_not_persist_a_guessed_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let old = Settings {
        bindings: vec![binding("read", "a", ""), binding("write", "b", "")],
        ..Default::default()
    };
    store.set("registry", &old).unwrap();
    let policy = Grants::default().own("bundled", &["read", "write", "added"]);
    assert!(Registry::load(&store, vec![], &policy).await.is_err());
    let saved: Settings = store.get("registry").unwrap().unwrap();
    assert_eq!(saved.bindings, old.bindings);
}

#[tokio::test]
async fn protected_global_repair_preserves_one_owner_or_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default().protected_global_group("initial", &["list", "edit"]);
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    for name in ["initial", "alternate"] {
        registry.plugins.insert(
            name.into(),
            Plugin::fixture(
                Manifest::new(name, "Global catalog", "")
                    .capability(Capability::new("list", "List", Effect::Read))
                    .capability(Capability::new("edit", "Edit", Effect::Write)),
                if name == "initial" {
                    PluginSource::Distribution
                } else {
                    PluginSource::Installed
                },
            ),
        );
    }
    pin_for_binding(&mut registry, &store, "alternate");
    let bind =
        |plugin: &str| Invoke::new("plugin.bind", json!({"capability":"list","plugin":plugin}));
    let read = Invoke::new("list", json!({})).app("one");
    assert_eq!(registry.select(&read).unwrap().id(), "initial");
    // During upgrade, only a unique implicit choice may be persisted.
    let mut legacy = registry.clone();
    legacy.config.initialized.clear();
    legacy.config.bindings.clear();
    assert!(!legacy.seed_defaults(&policy).unwrap());
    assert!(legacy.select(&read).is_err());
    assert!(
        legacy.diagnostics()["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["code"] == "missing_global_owner" && issue["capability"] == "list")
    );
    let mut explicit = legacy.clone();
    explicit.manage(&store, &bind("alternate"), true).unwrap();
    assert_eq!(explicit.select(&read).unwrap().id(), "alternate");
    assert!(explicit.manage(&store, &bind("initial"), true).is_err());
    let info = &mut legacy.plugins.get_mut("initial").unwrap().info;
    info.enabled = false;
    info.status = "disabled".into();
    let mut incomplete = legacy.clone();
    incomplete.config.migrated.insert("edit".into());
    assert!(!incomplete.seed_defaults(&policy).unwrap());
    assert!(incomplete.select(&read).is_err());
    assert!(incomplete.manage(&store, &bind("alternate"), true).is_err());
    assert!(legacy.seed_defaults(&policy).unwrap());
    assert_eq!(legacy.select(&read).unwrap().id(), "alternate");
    legacy.plugins = registry.plugins.clone();
    assert!(!legacy.seed_defaults(&policy).unwrap());
    assert_eq!(legacy.select(&read).unwrap().id(), "alternate");
    legacy.config.bindings.clear();
    assert!(!legacy.seed_defaults(&policy).unwrap());
    assert!(legacy.manage(&store, &bind("initial"), true).is_err());
    assert!(registry.manage(&store, &bind("alternate"), true).is_err());
    registry.config.bindings = vec![
        binding("list", "alternate", "one"),
        binding("edit", "initial", "two"),
    ];
    for owner in ["initial", "alternate"] {
        assert!(registry.manage(&store, &bind(owner), true).is_err());
    }
    registry.config.bindings[1].plugin = "alternate".into();
    assert!(registry.select(&read).is_err());
    assert!(registry.manage(&store, &bind("initial"), true).is_err());
    let plan = registry.manage(&store, &bind("alternate"), false).unwrap();
    assert_eq!(plan["replaced"], json!(registry.config.bindings));
    assert_eq!(
        registry.manage(&store, &bind("alternate"), true).unwrap(),
        plan
    );
    assert_eq!(registry.select(&read).unwrap().id(), "alternate");
    let unbind = Invoke::new("plugin.unbind", json!(binding("edit", "alternate", "")));
    assert!(registry.manage(&store, &unbind, true).is_err());
    registry.plugins.remove("alternate");
    assert!(registry.select(&read).is_err());
    registry.config.bindings.clear();
    assert!(registry.select(&read).is_err());
    let reopened = Registry::load(&store, vec![], &policy).await.unwrap();
    assert_eq!(
        reopened.config.bindings,
        vec![
            binding("list", "alternate", ""),
            binding("edit", "alternate", "")
        ]
    );
}

#[tokio::test]
async fn quarantined_names_cannot_gain_new_store_bindings_or_allow_implicit_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default().own("new-owner", &["read", "write"]);
    let mut old = Settings::default();
    old.installed.insert("new-owner".into(), "ab".repeat(32));
    for had_data in [false, true] {
        if had_data {
            old.bindings.push(binding("read", "new-owner", ""));
        }
        store.set("registry", &old).unwrap();
        let bundled = Bundled::process_v1(
            temp.path().join("missing"),
            "cd".repeat(32),
            Manifest::new("new-owner", "Store", ""),
        )
        .unwrap();
        let mut registry = Registry::load(&store, vec![bundled], &policy)
            .await
            .unwrap();
        let saved: Settings = store.get("registry").unwrap().unwrap();
        assert_eq!(saved.bindings, old.bindings);
        let m = Manifest::new("alternative", "Unused", "").capability(Capability::new(
            "write",
            "Write",
            Effect::Write,
        ));
        registry
            .plugins
            .insert(m.id.clone(), Plugin::fixture(m, PluginSource::Installed));
        let req = Invoke::new("write", json!({}));
        assert!(matches!(registry.select(&req), Err(e) if e.code == "unavailable"));
        let issues = registry.diagnostics();
        let item = issues["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["code"] == "bundled_name_conflict")
            .unwrap();
        assert_eq!(
            item["repair"].as_str().unwrap().contains("原发行版"),
            had_data
        );
        let disable = Invoke::new("plugin.disable", json!({"id":"new-owner"}));
        registry.manage(&store, &disable, true).unwrap();
        let remove = Invoke::new("plugin.uninstall", json!({"id":"new-owner"}));
        assert_eq!(registry.manage(&store, &remove, false).is_err(), had_data);
    }
}

#[test]
fn a_transport_projection_cannot_make_an_installed_program_trusted() {
    let mut plugin = Plugin::fixture(
        Manifest::new("external", "Example", ""),
        PluginSource::Installed,
    );
    plugin.info.builtin = true;
    plugin.info.source = Some(PluginSource::Distribution);
    assert!(!plugin.is_distribution());
    assert!(Registry::default().verify_executable(&plugin).is_err());
}

#[tokio::test]
async fn uninstall_before_a_release_adds_the_name_still_preserves_external_data() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("state")).unwrap();
    let policy = Grants::default();
    let mut old = Settings::default();
    old.installed.insert("future".into(), "ab".repeat(32));
    old.disabled.insert("future".into());
    store.set("registry", &old).unwrap();
    let data = store.home().join("data/future");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("value"), "external").unwrap();
    let mut registry = Registry::load(&store, vec![], &policy).await.unwrap();
    registry
        .manage(
            &store,
            &Invoke::new("plugin.uninstall", json!({"id":"future"})),
            true,
        )
        .unwrap();
    let release = || {
        vec![Bundled::fixture(
            std::env::current_exe().unwrap(),
            Manifest::new("future", "Released", "").capability(Capability::new(
                "future.read",
                "Read",
                Effect::Read,
            )),
        )]
    };
    let held = Registry::load(&store, release(), &policy).await.unwrap();
    assert_eq!(held.name_conflict("future"), Some("retained_external_data"));
    assert_eq!(held.plugin("future").unwrap().info.status, "failed");
    let archive = temp.path().join("archive");
    fs::rename(data, &archive).unwrap();
    let restored = Registry::load(&store, release(), &policy).await.unwrap();
    assert!(restored.name_conflict("future").is_none());
    assert_eq!(restored.plugin("future").unwrap().info.status, "ready");
    assert_eq!(
        fs::read_to_string(archive.join("value")).unwrap(),
        "external"
    );
}
