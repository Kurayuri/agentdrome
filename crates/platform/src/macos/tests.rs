use super::*;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

fn root() -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
    Ok(dir)
}

#[test]
fn rejects_nonlocal_or_invalid_paths_before_creation() -> Result<()> {
    let dir = root()?;
    for path in ["", "/", "//host/state", "relative/path", "/a/../b"] {
        assert!(check_private_dir(Path::new(path)).is_err());
    }
    for path in ["nested/../leaf", "bad/\0leaf", &"child/".repeat(65)] {
        assert!(walk(File::open(dir.path())?, Path::new(path), true).is_err());
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    assert!(ensure_private_dir(Path::new("relative")).is_err());
    Ok(())
}

#[test]
fn opened_ancestors_gate_creation_and_existing_directories_must_be_private() -> Result<()> {
    let dir = root()?;
    let base = dir.path();
    let verify = |path: &str, create| walk(File::open(base)?, Path::new(path), create);
    assert!(verify("parent/home", false).is_err());
    assert_eq!(fs::read_dir(base)?.count(), 0);
    verify("parent/home", true)?;
    for path in ["parent", "parent/home"] {
        let meta = fs::metadata(base.join(path))?;
        assert_eq!(meta.mode() & 0o7777, 0o700);
    }
    verify("parent/home", false)?;
    fs::set_permissions(base.join("parent"), Permissions::from_mode(0o755))?;
    verify("parent/home", false)?;
    assert!(verify("parent", true).is_err());
    for mode in [0o770, 0o777, 0o1777] {
        fs::set_permissions(base.join("parent"), Permissions::from_mode(mode))?;
        assert!(verify("parent/home", false).is_err());
        assert!(verify("parent/new", true).is_err());
        assert!(!base.join("parent/new").exists());
    }
    Ok(())
}

#[test]
fn no_links_or_non_directories_are_followed() -> Result<()> {
    let dir = root()?;
    let outside = root()?;
    symlink(outside.path(), dir.path().join("alias"))?;
    fs::write(dir.path().join("file"), "test")?;
    for name in ["alias", "alias/", "alias/home", "file", "file/home"] {
        assert!(walk(File::open(dir.path())?, Path::new(name), true).is_err());
    }
    assert_eq!(fs::read_dir(outside.path())?.count(), 0);
    Ok(())
}

#[test]
fn file_requires_one_link_and_mode_0600() -> Result<()> {
    let dir = root()?;
    let path = dir.path().join("file");
    let file = File::create(&path)?;
    file.set_permissions(Permissions::from_mode(0o600))?;
    check_private_file(&file)?;
    file.set_permissions(Permissions::from_mode(0o640))?;
    assert!(check_private_file(&file).is_err());
    file.set_permissions(Permissions::from_mode(0o600))?;
    fs::hard_link(&path, dir.path().join("shared"))?;
    assert!(check_private_file(&file).is_err());
    assert!(check_private_file(&File::open(dir.path())?).is_err());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn darwin_acl_rejects_grants_even_on_mode_0700() -> Result<()> {
    let dir = root()?;
    let check = || walk(File::open(dir.path())?, Path::new("child"), true);
    let change = |args: &[&str]| -> Result<()> {
        let status = std::process::Command::new("/bin/chmod")
            .args(args)
            .arg(dir.path())
            .status()?;
        ensure!(status.success(), "chmod on the test fixture failed");
        Ok(())
    };
    change(&["+a", "everyone allow list"])?;
    assert!(check().is_err());
    assert!(!dir.path().join("child").exists());
    change(&["-N"])?;
    change(&["+a", "everyone deny delete"])?;
    let result = check();
    change(&["-N"])?;
    result
}
