use super::*;

#[tokio::test]
async fn orphaned_state_is_quarantined_without_disturbing_a_known_empty_directory()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::open(&tmp.path().join("home"))?;
    let data = store.home().join("data/linked");
    fs::create_dir_all(&data)?;
    let policy = Grants::default();
    let empty = Registry::load(&store, release(), &policy).await?;
    assert_eq!(empty.plugin("linked")?.info.status, "ready");
    fs::write(data.join("history"), "private")?;
    for _ in 0..2 {
        let held = Registry::load(&store, release(), &policy).await?;
        assert_eq!(held.name_conflict("linked"), Some("retained_external_data"));
        assert!(held.select(&request("read")).is_err());
    }
    let archive = tmp.path().join("archive");
    fs::rename(&data, &archive)?;
    let clean = Registry::load(&store, release(), &policy).await?;
    assert_eq!(clean.plugin("linked")?.info.status, "ready");
    assert_eq!(fs::read_to_string(archive.join("history"))?, "private");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_to_an_empty_directory_does_not_prove_provenance() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::open(&tmp.path().join("home"))?;
    let external = tmp.path().join("empty");
    fs::create_dir(&external)?;
    let root = store.home().join("data");
    fs::create_dir_all(&root)?;
    std::os::unix::fs::symlink(&external, root.join("linked"))?;
    let registry = Registry::load(&store, release(), &Grants::default()).await?;
    assert_eq!(
        registry.name_conflict("linked"),
        Some("retained_external_data")
    );
    assert_eq!(fs::read_dir(external)?.count(), 0);
    Ok(())
}
