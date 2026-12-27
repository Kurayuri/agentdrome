use super::*;

#[tokio::test]
async fn upgrade_and_rollback_retain_disablement_and_never_restore_grants() {
    let (_dir, store, mut registry) = setup().await;
    let original = apply(&mut registry, &store, install(1)).await;
    for id in ["meter", "brief"] {
        enable(&mut registry, &store, id, true);
    }
    let grant = Invoke::new(
        "plugin.authorize",
        json!({"id":"brief","allow":["meter.read"]}),
    );
    registry.manage(&store, &grant, true).unwrap();
    assert!(registry.package_plan(&store, NODE, install(1)).is_err());
    let lease = registry.lease("brief");
    let incoming = PackageChange::Install(
        Fixture {
            version: 2,
            extra_permission: true,
            ..Default::default()
        }
        .build(),
    );
    let plan = registry
        .package_plan(&store, NODE, incoming.clone())
        .unwrap();
    assert_eq!(plan.drain, ["meter", "brief"]);
    let brief = &plan.report["components"][0];
    assert_eq!(brief["id"], "brief");
    assert_eq!(brief["permissions"]["added"], json!(["files.read"]));
    assert_eq!(brief["current_grants"], json!(["meter.read"]));
    assert_eq!(brief["next_grants"], json!([]));
    assert_eq!(brief["next_enabled"], false);
    assert_eq!(plan.report["components"][1]["next_enabled"], true);
    let approved = plan.report.clone();
    let pending = plan.prepare(&store, &approved, || Ok(())).await.unwrap();
    // Interruption after staging but before publication leaves version 1 active.
    drop(pending);
    lease.check().unwrap();
    assert_eq!(load(&store).await.package_list(), registry.package_list());
    assert_eq!(apply(&mut registry, &store, incoming).await, approved);
    assert!(lease.check().is_err());
    assert!(registry.plugin("meter").unwrap().info.enabled);
    assert!(!registry.plugin("brief").unwrap().info.enabled);
    assert!(registry.plugin("brief").unwrap().info.grants.is_empty());
    enable(&mut registry, &store, "meter", false);
    let mut registry = load(&store).await;
    let report = apply(&mut registry, &store, PackageChange::Rollback(ID.into())).await;
    assert_eq!(report["action"], "rollback");
    assert_eq!(report["next"], original["next"]);
    let fresh = load(&store).await;
    for id in ["meter", "brief"] {
        let info = &fresh.plugin(id).unwrap().info;
        assert!(!info.enabled);
        assert!(info.grants.is_empty());
        assert_eq!(info.manifest.version, "1.0.0");
    }
    assert_eq!(
        fresh.package_list()["packages"][0]["previous"],
        approved["next"]
    );
}

#[tokio::test]
async fn stale_settings_epoch_or_modified_archive_never_publish() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let plan = registry.package_plan(&store, NODE, install(2)).unwrap();
    let approval = plan.report.clone();
    enable(&mut registry, &store, "meter", true);
    assert!(
        plan.prepare(&store, &approval, || panic!("stale discovery"))
            .await
            .is_err()
    );

    let pending = prepare(&registry, &store, install(2)).await;
    enable(&mut registry, &store, "meter", false);
    enable(&mut registry, &store, "meter", true);
    assert!(
        registry
            .publish_package(&store, pending.seal().await.unwrap(), || Ok(()))
            .is_err()
    );

    let pending = prepare(&registry, &store, install(2)).await;
    assert!(
        load(&store)
            .await
            .publish_package(&store, pending.seal().await.unwrap(), || Ok(()))
            .is_err()
    );

    let lease = registry.lease("meter");
    let pending = prepare(&registry, &store, install(2)).await;
    let release = &pending.candidate().config.packages[ID].active;
    fs::write(
        release.path(store.home()).unwrap().join("ui/page.html"),
        "changed",
    )
    .unwrap();
    assert!(pending.seal().await.is_err());
    assert!(prepare_failed(&registry, &store, install(2)).await);
    lease.check().unwrap();
    let fresh = load(&store).await;
    assert_eq!(
        fresh.plugin("meter").unwrap().info.manifest.version,
        "1.0.0"
    );
    assert_eq!(fresh.package_list(), registry.package_list());
}

async fn prepare_failed(registry: &Registry, store: &Store, input: PackageChange) -> bool {
    let plan = registry.package_plan(store, NODE, input).unwrap();
    let approval = plan.report.clone();
    plan.prepare(store, &approval, || Ok(())).await.is_err()
}

#[tokio::test]
async fn uninstall_requires_disabled_unbound_members_and_retains_private_data() {
    let (dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let removal = PackageChange::Uninstall(ID.into());
    enable(&mut registry, &store, "meter", true);
    assert!(
        registry
            .package_plan(&store, NODE, removal.clone())
            .is_err()
    );
    let binding = json!({"capability":"meter.read","plugin":"meter","app":"","instance":""});
    registry
        .manage(&store, &Invoke::new("plugin.bind", binding.clone()), true)
        .unwrap();
    enable(&mut registry, &store, "meter", false);
    assert!(
        registry
            .package_plan(&store, NODE, removal.clone())
            .is_err()
    );
    registry
        .manage(&store, &Invoke::new("plugin.unbind", binding), true)
        .unwrap();
    let paths = ["data/meter", "cordis/brief", "data/other"];
    for name in paths {
        let folder = store.home().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("owned"), b"private").unwrap();
    }
    let report = apply(&mut registry, &store, removal).await;
    assert_eq!(report["next"], Value::Null);
    let fresh = load(&store).await;
    assert!(fresh.plugins.is_empty());
    assert!(fresh.config.installed.is_empty());
    assert!(fresh.config.manifests.is_empty());
    for id in ["meter", "brief"] {
        assert!(fresh.ensure_standalone_plugin(id).is_err());
    }
    for name in paths {
        assert_eq!(
            fs::read(store.home().join(name).join("owned")).unwrap(),
            b"private"
        );
    }
    // Only this package can reclaim its retained private state.
    assert!(fresh.package_plan(&store, NODE, install(1)).is_ok());
    fs::rename(store.home().join("cordis/brief"), dir.path().join("saved")).unwrap();
    let fresh = load(&store).await;
    fresh.ensure_standalone_plugin("brief").unwrap();
    assert!(fresh.ensure_standalone_plugin("meter").is_err());
}

#[tokio::test]
async fn a_single_program_cannot_be_silently_adopted_by_a_package() {
    let (dir, store, mut registry) = setup().await;
    let package = Fixture {
        version: 1,
        ..Default::default()
    }
    .build();
    let exe = dir.path().join("original");
    crate::process::fixture::executable(&exe, package.resource("bin/meter").unwrap()).unwrap();
    registry.install(&store, &exe, &[]).await.unwrap();
    registry.ensure_standalone_plugin("meter").unwrap();
    assert!(
        registry
            .package_plan(&store, NODE, PackageChange::Install(package))
            .is_err()
    );
    let fresh = load(&store).await;
    assert_eq!(fresh.plugins.len(), 1);
    assert!(fresh.package_owner("meter").is_none());
}

#[tokio::test]
async fn a_fresh_cli_cannot_reuse_an_approval_from_another_registry_snapshot() {
    let (_dir, store, mut registry) = setup().await;
    let first = registry.package_plan(&store, NODE, install(1)).unwrap();
    let unrelated = scripts_only(7, "independent", "different");
    apply(&mut registry, &store, unrelated).await;
    let restarted = load(&store).await;
    let new = restarted.package_plan(&store, NODE, install(1)).unwrap();
    assert_eq!(first.report["generation"], new.report["generation"]);
    assert_eq!(first.report["components"], new.report["components"]);
    assert_ne!(
        first.report["registry_digest"],
        new.report["registry_digest"]
    );
    assert!(
        new.prepare(&store, &first.report, || panic!("stale approval"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn native_providers_keep_the_catalog_visibility_and_builtin_restrictions() {
    let package = PackageChange::Install(
        Fixture {
            version: 1,
            local_meter: true,
            ..Default::default()
        }
        .build(),
    );
    let reserved = Grants::default()
        .scoped(&["meter.local"])
        .builtin_only("builtin", &["meter.local"]);
    for policy in [
        reserved,
        Grants::default().direct("meter.local"),
        Grants::default().direct("meter.read"),
    ] {
        let (_dir, store, _) = setup().await;
        let restricted = Registry::load(&store, vec![], &policy).await.unwrap();
        assert!(
            restricted
                .package_plan(&store, NODE, package.clone())
                .is_err()
        );
    }
    let (_dir, store, _) = setup().await;
    let scoped = Grants::default().scoped(&["meter.local"]);
    let mut registry = Registry::load(&store, vec![], &scoped).await.unwrap();
    apply(&mut registry, &store, package).await;
    let fresh = Registry::load(&store, vec![], &scoped).await.unwrap();
    let declaration = &fresh.plugin("meter").unwrap().info.manifest;
    assert_eq!(
        declaration.find("meter.local").unwrap().visibility,
        Visibility::Local
    );
    assert!(!fresh.plugin("meter").unwrap().info.enabled);
}
