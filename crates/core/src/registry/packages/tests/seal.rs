use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

fn replace_identical(path: &Path) {
    let before = path.metadata().unwrap();
    let sibling = path.with_extension("tmp");
    fs::copy(path, &sibling).unwrap();
    fs::rename(sibling, path).unwrap();
    assert_ne!(before.ino(), path.metadata().unwrap().ino());
}

#[tokio::test]
async fn identical_file_replacements_during_activation_and_before_commit_are_stale() {
    let (_dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let original = registry.package_list();
    let prepared = prepare(&registry, &store, install(2)).await;
    let next = &prepared.candidate().config.packages[ID].active;
    let folder = next.path(store.home()).unwrap();
    replace_identical(&folder.join("scripts/brief.mjs"));
    next.read(store.home()).unwrap();
    assert!(prepared.seal().await.is_err());

    let active = registry.config.packages[ID]
        .active
        .path(store.home())
        .unwrap();
    for file in [
        folder.join("manifest.json"),
        folder.join("ui/page.html"),
        active.join("bin/meter"),
    ] {
        let sealed = prepare(&registry, &store, install(2))
            .await
            .seal()
            .await
            .unwrap();
        replace_identical(&file);
        assert!(
            registry
                .publish_package(&store, sealed, || panic!("stale package"))
                .is_err()
        );
    }
    assert_eq!(load(&store).await.package_list(), original);
}

#[tokio::test]
async fn final_review_rejects_changed_links_modes_and_authority() {
    let (dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, install(1)).await;
    let pending = prepare(&registry, &store, install(2)).await;
    let next = pending.candidate().config.packages[ID]
        .active
        .path(store.home())
        .unwrap();
    let sealed = pending.seal().await.unwrap();
    assert!(
        registry
            .publish_package(&store, sealed, || Err(changed()))
            .is_err()
    );
    let sealed = prepare(&registry, &store, install(2))
        .await
        .seal()
        .await
        .unwrap();
    let folder = next.join("ui");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(registry.publish_package(&store, sealed, || Ok(())).is_err());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();

    let sealed = prepare(&registry, &store, install(2))
        .await
        .seal()
        .await
        .unwrap();
    let page = folder.join("page.html");
    let link = dir.path().join("hard-link");
    fs::hard_link(&page, &link).unwrap();
    assert!(registry.publish_package(&store, sealed, || Ok(())).is_err());
    fs::remove_file(link).unwrap();
    let sealed = prepare(&registry, &store, install(2))
        .await
        .seal()
        .await
        .unwrap();
    let outside = dir.path().join("outside");
    fs::rename(&folder, &outside).unwrap();
    symlink(outside, &folder).unwrap();
    assert!(registry.publish_package(&store, sealed, || Ok(())).is_err());
    assert_eq!(
        load(&store)
            .await
            .plugin("meter")
            .unwrap()
            .info
            .manifest
            .version,
        "1.0.0"
    );
}
