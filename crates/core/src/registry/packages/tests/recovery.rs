use super::*;
use rusqlite::Connection;
use std::{
    fs::File,
    os::unix::{
        fs::{PermissionsExt, symlink},
        io::AsRawFd,
    },
};

fn review(store: &Store) -> (Connection, File) {
    let root = File::open(store.home()).unwrap();
    let db = Connection::open(store.home().join("host.sqlite3")).unwrap();
    assert!(
        Store::validate_recovery(&db, &Grants::default())
            .unwrap()
            .is_empty()
    );
    Store::validate_recovery_packages(&db, &root).unwrap();
    (db, root)
}

#[tokio::test]
async fn recovery_verifies_both_archives_below_a_pinned_directory() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    apply(&mut registry, &store, install(2)).await;
    let (db, root) = review(&store);
    let record = &registry.config.packages[ID];
    let archive = record.previous.as_ref().unwrap();
    let magic = format!(
        "/proc/self/fd/{}/packages/{}",
        root.as_raw_fd(),
        archive.sha256
    );
    assert!(PackageCandidate::read(Path::new(&magic)).is_err());

    let folder = archive.path(store.home()).unwrap();
    let entry = folder.join("bin/meter");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Store::validate_recovery_packages(&db, &root).is_err());
    fs::set_permissions(entry, fs::Permissions::from_mode(0o700)).unwrap();
    Store::validate_recovery_packages(&db, &root).unwrap();

    fs::write(folder.join("ui/page.html"), b"damaged").unwrap();
    assert!(Store::validate_recovery_packages(&db, &root).is_err());
    let fresh = load(&store).await;
    assert_eq!(
        fresh.plugin("meter").unwrap().info.manifest.version,
        "2.0.0"
    );
    assert!(
        fresh
            .package_plan(&store, NODE, PackageChange::Rollback(ID.into()))
            .is_err()
    );
}

#[tokio::test]
async fn no_fallback_on_partial_damage_and_rollback_keeps_only_verified_bytes() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    apply(&mut registry, &store, install(2)).await;
    for name in ["meter", "brief"] {
        enable(&mut registry, &store, name, true);
    }
    let (db, root) = review(&store);
    let current = registry.config.packages[ID]
        .active
        .path(store.home())
        .unwrap();
    let standalone = store.home().join("installed");
    fs::create_dir_all(&standalone).unwrap();
    fs::copy(
        current.join("bin/meter"),
        standalone.join(registry.installed_digest("meter").unwrap()),
    )
    .unwrap();
    fs::write(current.join("ui/page.html"), b"damaged").unwrap();
    assert!(Store::validate_recovery_packages(&db, &root).is_err());
    let mut fresh = load(&store).await;
    for name in ["meter", "brief"] {
        let plugin = fresh.plugin(name).unwrap();
        assert_eq!(plugin.info.status, "failed");
        assert!(plugin.program.verify(PluginSource::Installed).is_err());
    }
    assert!(fresh.package_plan(&store, NODE, install(3)).is_err());
    let report = apply(&mut fresh, &store, PackageChange::Rollback(ID.into())).await;
    assert_eq!(report["current_verified"], false);
    assert!(fresh.config.packages[ID].previous.is_none());
    Store::validate_recovery_packages(&db, &root).unwrap();
    let restored = load(&store).await;
    assert_eq!(
        restored.plugin("brief").unwrap().info.manifest.version,
        "1.0.0"
    );
    assert_eq!(restored.plugin("meter").unwrap().info.status, "ready");
    assert!(!store.home().join("discovery").exists());
}

#[tokio::test]
async fn recovery_rejects_parent_links_and_inconsistent_registration() {
    let (dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let (db, root) = review(&store);
    let mut settings = json!(&registry.config);
    settings["installed"]["meter"] = json!("f".repeat(64));
    assert!(crate::registry::recovered_files(&settings.to_string(), &Grants::default()).is_err());
    let mut settings = json!(&registry.config);
    settings["manifests"]["brief"]["version"] = json!("9.0.0");
    assert!(crate::registry::recovered_files(&settings.to_string(), &Grants::default()).is_err());

    let source = store.home().join("packages");
    let outside = dir.path().join("moved");
    fs::rename(&source, &outside).unwrap();
    symlink(&outside, &source).unwrap();
    assert!(Store::validate_recovery_packages(&db, &root).is_err());
    let quarantined = load(&store).await;
    assert_eq!(quarantined.plugin("meter").unwrap().info.status, "failed");
}

#[tokio::test]
async fn historical_components_keep_their_own_identifiers_and_digests() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let meter = registry.installed_digest("meter").unwrap().to_owned();
    let brief = registry.installed_digest("brief").unwrap().to_owned();
    apply(&mut registry, &store, scripts_only(2, ID, "brief")).await;
    let mut fresh = load(&store).await;
    assert!(fresh.plugin("meter").is_err());
    assert!(fresh.ensure_standalone_plugin("Meter").is_err());
    assert!(fresh.ensure_standalone_program("other", &meter).is_err());
    assert!(fresh.ensure_standalone_program("other", &brief).is_err());
    // A new ID may not claim the digest of a retained program.
    assert!(
        fresh
            .package_plan(&store, NODE, scripts_only(1, "second", "other"))
            .is_err()
    );
    // A different program may not take the name of a removed component.
    assert!(
        fresh
            .package_plan(&store, NODE, scripts_only(3, "second", "meter"))
            .is_err()
    );
    apply(&mut fresh, &store, PackageChange::Rollback(ID.into())).await;
    assert_eq!(fresh.installed_digest("meter"), Some(meter.as_str()));
    apply(&mut fresh, &store, scripts_only(2, ID, "brief")).await;
    apply(&mut fresh, &store, scripts_only(3, ID, "brief")).await;
    fresh.ensure_standalone_program("meter", &meter).unwrap();
    fresh.ensure_standalone_program("other", &brief).unwrap();
}

#[tokio::test]
async fn static_registration_rejects_incoherent_history_without_running_old_code() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    apply(&mut registry, &store, scripts_only(2, ID, "brief")).await;
    let persisted = json!(&registry.config);
    let invalid = |raw: &Value| {
        assert!(crate::registry::recovered_files(&raw.to_string(), &Grants::default()).is_err())
    };
    let mut raw = persisted.clone();
    raw["installed"]["other"] =
        persisted["packages"][ID]["previous"]["manifest"]["resources"][0]["sha256"].clone();
    invalid(&raw);
    let mut raw = persisted.clone();
    raw["packages"][ID]["previous"] = persisted["packages"][ID]["active"].clone();
    invalid(&raw);
    let mut raw = persisted.clone();
    raw["packages"][ID]["previous"]["manifest"]["components"][0]["entry"] = json!("../unknown");
    invalid(&raw);
    let mut raw = persisted.clone();
    raw["grants"]["brief"] = json!(["not.declared"]);
    invalid(&raw);
    let mut raw = persisted;
    raw["package_retained"] = json!({"meter":"another"});
    invalid(&raw);
    assert!(!store.home().join("discovery").exists());
}
