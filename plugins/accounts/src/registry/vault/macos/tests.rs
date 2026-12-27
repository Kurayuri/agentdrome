use super::*;
use crate::registry::vault::fixture;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, btree_map::Entry},
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[cfg(target_os = "macos")]
thread_local! {
    pub(super) static MEMORY: Memory = Memory::default();
}

#[derive(Default)]
pub(super) struct Memory {
    items: RefCell<BTreeMap<String, Key>>,
    locked: Cell<bool>,
    fail_read: Cell<bool>,
    calls: Cell<usize>,
}

impl Memory {
    fn enter(&self) -> Result<()> {
        self.calls.set(self.calls.get() + 1);
        ensure!(!self.locked.get(), "test keychain locked");
        Ok(())
    }
}

impl Store for Memory {
    fn add(&self, account: &str, key: &Key) -> Result<()> {
        self.enter()?;
        if let Entry::Vacant(entry) = self.items.borrow_mut().entry(account.to_owned()) {
            entry.insert(key.clone());
            Ok(())
        } else {
            anyhow::bail!("duplicate keychain entry")
        }
    }

    fn read(&self, account: &str) -> Result<Key> {
        self.enter()?;
        ensure!(!self.fail_read.get(), "test read refused");
        self.items
            .borrow()
            .get(account)
            .cloned()
            .context("test keychain entry missing")
    }

    fn discard(&self, account: &str) -> Result<()> {
        self.enter()?;
        self.items.borrow_mut().remove(account);
        Ok(())
    }
}

#[test]
fn marker_stores_no_key_and_is_bound_to_one_directory() -> Result<()> {
    let store = Memory::default();
    let one = fixture()?;
    let two = fixture()?;
    let a = one.path().join("vault.key");
    let b = two.path().join("vault.key");
    let sealed = load_with(one.path(), true, &store)?.seal("id", "synthetic")?;
    let reread = load_with(one.path(), false, &store)?;
    assert_eq!(*reread.open("id", &sealed)?, "synthetic");
    let marker = fs::read(&a)?;
    assert!(marker.starts_with(PURPOSE) && marker.len() == SIZE);
    assert_eq!(store.items.borrow().len(), 1);
    for key in store.items.borrow().values() {
        assert!(!marker.windows(32).any(|window| window == key.as_ref()));
    }
    fs::copy(a, &b)?;
    assert!(load_with(two.path(), true, &store).is_err());
    assert_eq!(fs::read(&b)?, marker);
    assert_eq!(store.items.borrow().len(), 1);
    fs::remove_file(&b)?;
    let new = load_with(two.path(), true, &store)?;
    assert!(new.open("id", &sealed).is_err());
    assert_ne!(fs::read(b)?, marker);
    assert_eq!(store.items.borrow().len(), 2);
    Ok(())
}

#[test]
fn locked_missing_and_failed_readback_never_replace_existing_items() -> Result<()> {
    let store = Memory::default();
    let dir = fixture()?;
    let root = dir.path();
    let file = root.join("vault.key");
    assert!(load_with(root, false, &store).is_err());
    store.locked.set(true);
    assert!(load_with(root, true, &store).is_err());
    assert!(!file.exists());
    assert!(store.items.borrow().is_empty());

    store.locked.set(false);
    store.fail_read.set(true);
    assert!(load_with(root, true, &store).is_err());
    assert_eq!(fs::read_dir(root)?.count(), 0);
    assert!(store.items.borrow().is_empty());

    store.fail_read.set(false);
    load_with(root, true, &store)?;
    let marker = fs::read(&file)?;
    store.locked.set(true);
    assert!(load_with(root, true, &store).is_err());
    assert_eq!(store.items.borrow().len(), 1);
    assert_eq!(fs::read(&file)?, marker);
    store.locked.set(false);
    store.items.borrow_mut().clear();
    assert!(load_with(root, true, &store).is_err());
    assert_eq!(fs::read(file)?, marker);
    assert!(store.items.borrow().is_empty());
    Ok(())
}

#[test]
fn corrupt_legacy_linked_or_readable_marker_stops_before_lookup() -> Result<()> {
    let store = Memory::default();
    let dir = fixture()?;
    let root = dir.path();
    let file = root.join("vault.key");
    let other = root.join("other");
    load_with(root, true, &store)?;
    let marker = fs::read(&file)?;
    store.calls.set(0);
    for invalid in [
        vec![7; 32],
        vec![0; SIZE],
        vec![1; SIZE + 1],
        Vec::new(),
        [PURPOSE, &[0u8; 16]].concat(),
    ] {
        fs::write(&file, &invalid)?;
        assert!(load_with(root, true, &store).is_err());
        assert_eq!(fs::read(&file)?, invalid);
    }
    fs::write(&file, &marker)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    assert!(load_with(root, true, &store).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    fs::hard_link(&file, &other)?;
    assert!(load_with(root, true, &store).is_err());
    fs::remove_file(&file)?;
    symlink(&other, &file)?;
    assert!(load_with(root, true, &store).is_err());
    assert_eq!(fs::read(other)?, marker);
    assert_eq!(store.calls.get(), 0);
    Ok(())
}

#[test]
fn failed_publish_discards_only_its_own_fresh_item() -> Result<()> {
    let store = Memory::default();
    let dir = fixture()?;
    let root = dir.path();
    load_with(root, true, &store)?;
    let file = root.join("vault.key");
    let marker = fs::read(&file)?;
    assert!(provision(root, &file, &store).is_err());
    assert_eq!(fs::read(&file)?, marker);
    assert_eq!(store.items.borrow().len(), 1);
    load_with(root, false, &store)?;
    Ok(())
}
