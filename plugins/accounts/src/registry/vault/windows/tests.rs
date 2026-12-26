use super::*;

#[test]
fn current_user_reopens_only_the_registry_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("vault.key");
    assert!(Vault::from_file(root, None, false).is_err());
    assert!(!path.exists());
    let sealed = Vault::from_file(root, None, true)?.seal("fixture", "synthetic")?;
    let file = fs::read(&path)?;
    assert!(file.starts_with(PURPOSE));
    assert!(file.len() > PURPOSE.len() + SHA256.output_len());
    assert_eq!(fs::read_dir(root)?.count(), 1);
    for create in [false, true] {
        let vault = Vault::from_file(root, None, create)?;
        assert_eq!(*vault.open("fixture", &sealed)?, "synthetic");
        assert_eq!(fs::read(&path)?, file);
        assert!(Vault::from_file(root, Some(&path), create).is_err());
    }
    let separate = tempfile::tempdir()?;
    let other = Vault::from_file(separate.path(), None, true)?;
    assert!(other.open("fixture", &sealed).is_err());
    assert_ne!(fs::read(separate.path().join("vault.key"))?, file);
    Ok(())
}

#[test]
fn never_promotes_or_overwrites_unrecognized_keys() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("vault.key");
    for bad in [
        vec![],
        vec![7u8; KEY_LEN],
        PURPOSE.to_vec(),
        vec![0; MAX_FILE + 1],
    ] {
        fs::write(&path, &bad)?;
        assert!(Vault::from_file(root, None, false).is_err());
        assert!(Vault::from_file(root, None, true).is_err());
        assert_eq!(fs::read(&path)?, bad);
    }
    Ok(())
}

#[test]
fn invalid_version_damaged_file_and_shared_key_are_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let path = root.join("vault.key");
    Vault::from_file(root, None, true)?;
    let file = fs::read(&path)?;
    let mut wrong_version = file.clone();
    wrong_version[PURPOSE.len() - 2] = b'2';
    let mut corrupted = file.clone();
    corrupted[PURPOSE.len()] ^= 1;
    let mut extra = file.clone();
    extra.push(0);
    for bad in [
        wrong_version,
        corrupted,
        extra,
        file[..file.len() - 1].to_vec(),
    ] {
        fs::write(&path, &bad)?;
        assert!(Vault::from_file(root, None, true).is_err());
        assert_eq!(fs::read(&path)?, bad);
    }
    fs::write(&path, &file)?;
    Vault::from_file(root, None, false)?;
    fs::hard_link(&path, root.join("duplicate"))?;
    assert!(Vault::from_file(root, None, true).is_err());
    assert_eq!(fs::read(&path)?, file);
    Ok(())
}
