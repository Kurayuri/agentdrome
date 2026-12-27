use super::super::{
    Release,
    fixture::{release, write_runtime},
    sha256,
};
use super::{FILE, LIMIT, V1};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

const HOST: &[u8] = b"\x7fELFtest host";
const PLUGINS: [&str; 3] = ["kicker", "lmfpd", "routing-fixed"];

fn marker() -> Value {
    json!({"format":1, "host_sha256":sha256(HOST), "plugins":PLUGINS})
}

fn write(root: &Path, name: &str, bytes: impl AsRef<[u8]>, mode: u32) -> Result<()> {
    let path = root.join(name);
    fs::write(&path, bytes)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn layout() -> Result<TempDir> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join("web"))?;
    for dir in [root.to_owned(), root.join("web")] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    write(root, "agentdrome", HOST, 0o700)?;
    write(root, "web/index.html", b"test", 0o600)?;
    Ok(tmp)
}

// Pin each mutated layout independently. Negative cases must still fail
// when the caller explicitly accepts the new package checksum.
fn pin(root: &Path) -> Result<Release> {
    release(root, Some("0.2.1"))
}

#[test]
fn only_unmarked_legacy_packages_may_omit_the_entire_runtime() -> Result<()> {
    let tmp = layout()?;
    let root = tmp.path();
    for name in PLUGINS {
        write(root, &format!("agentdrome-{name}"), b"old process", 0o700)?;
    }
    let enabled = BTreeSet::from(PLUGINS.map(String::from));
    for version in [None, Some("0.2.1")] {
        release(root, version)?.verify_enabled(&enabled)?;
    }
    for name in PLUGINS {
        fs::remove_file(root.join(format!("agentdrome-{name}")))?;
    }
    write(root, FILE, marker().to_string(), 0o600)?;
    for version in [None, Some("0.2.1"), Some("0.2.2"), Some("0.3.0")] {
        let err = release(root, version)?
            .verify_enabled(&enabled)
            .unwrap_err();
        assert!(err.to_string().contains("missing the Cordis runtime"));
    }
    write_runtime(root)?;
    pin(root)?.verify_enabled(&enabled)?;
    Ok(())
}

#[test]
fn only_verified_entries_satisfy_the_recorded_inventory() -> Result<()> {
    let tmp = layout()?;
    let root = tmp.path();
    write_runtime(root)?;
    let required = BTreeSet::from(PLUGINS.map(String::from));
    assert_eq!(V1, PLUGINS);
    let mut legacy = pin(root)?;
    for version in [None, Some("0.2.1")] {
        legacy.version = version.map(String::from);
        legacy.verify()?;
        assert!(legacy.verify_enabled(&required).is_err());
    }
    for name in PLUGINS {
        write(root, &format!("agentdrome-{name}"), b"old process", 0o700)?;
    }
    for version in ["0.2.1", "0.2.2"] {
        release(root, Some(version))?.verify_enabled(&required)?;
    }
    for name in PLUGINS {
        fs::remove_file(root.join(format!("agentdrome-{name}")))?;
    }
    write(root, FILE, marker().to_string(), 0o600)?;
    let linked = pin(root)?;
    linked.verify_enabled(&required)?;
    for absent in ["other", "builtins.json", "../local"] {
        let mut more = required.clone();
        more.insert(absent.to_owned());
        assert!(linked.verify_enabled(&more).is_err());
    }
    write(root, "agentdrome-other", b"process", 0o700)?;
    let mut mixed = required;
    mixed.insert("other".to_owned());
    pin(root)?.verify_enabled(&mixed)?;
    for name in PLUGINS {
        let path = format!("agentdrome-{name}");
        write(root, &path, b"shadow", 0o700)?;
        assert!(pin(root)?.verify().is_err());
        fs::remove_file(root.join(path))?;
    }
    Ok(())
}

#[test]
fn rejects_noncanonical_declarations_and_unbound_host() -> Result<()> {
    let tmp = layout()?;
    let root = tmp.path();
    write_runtime(root)?;
    for (field, value) in [
        ("format", json!(2)),
        ("extra", json!(true)),
        ("host_sha256", json!(sha256(HOST).to_uppercase())),
        ("plugins", json!(["kicker", "lmfpd"])),
        ("plugins", json!(["kicker", "lmfpd", "another"])),
        ("plugins", json!(["kicker", "lmfpd", "lmfpd"])),
        ("plugins", json!(["lmfpd", "kicker", "routing-fixed"])),
        ("plugins", json!(["kicker", "lmfpd", "routing-fixed", "x"])),
    ] {
        let mut table = marker();
        table[field] = value;
        write(root, FILE, table.to_string(), 0o600)?;
        assert!(pin(root)?.verify().is_err(), "{table}");
    }
    for invalid in [
        json!([1, sha256(HOST), PLUGINS]).to_string(),
        marker().to_string().replacen('{', r#"{"format":1,"#, 1),
        format!("{}{}", marker(), " ".repeat(LIMIT as usize)),
    ] {
        write(root, FILE, invalid, 0o600)?;
        assert!(pin(root)?.verify().is_err());
    }
    write(root, FILE, marker().to_string(), 0o600)?;
    write(root, "agentdrome", b"\x7fELFdifferent host", 0o700)?;
    assert!(pin(root)?.verify().is_err());
    Ok(())
}

#[test]
fn inventory_must_be_a_pinned_regular_nonexecutable_file() -> Result<()> {
    let tmp = layout()?;
    let root = tmp.path();
    write_runtime(root)?;
    let unlisted = pin(root)?;
    let table = marker().to_string();
    write(root, FILE, &table, 0o600)?;
    assert!(unlisted.verify().is_err());
    let release = pin(root)?;
    release.verify()?;
    write(root, FILE, format!("{table}\n"), 0o600)?;
    assert!(release.verify().is_err());
    for mode in [0o620, 0o602, 0o700, 0o601] {
        write(root, FILE, &table, mode)?;
        assert!(release.verify().is_err());
    }
    write(root, FILE, &table, 0o600)?;
    let path = root.join(FILE);
    let other = tempfile::tempdir()?;
    let alias = other.path().join("alias");
    fs::hard_link(&path, &alias)?;
    assert!(release.verify().is_err());
    fs::remove_file(&path)?;
    assert!(release.verify().is_err());
    symlink(&alias, &path)?;
    assert!(release.verify().is_err());
    fs::remove_file(&path)?;
    fs::create_dir(path)?;
    assert!(unlisted.verify().is_err());
    Ok(())
}
