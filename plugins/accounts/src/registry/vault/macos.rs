//! A registry stores a non-secret lookup marker. Its 256-bit master key
//! lives in exactly one macOS user keychain, never in the marker.
#[cfg(target_os = "macos")]
mod keychain;
#[cfg(test)]
mod tests;

use super::{Vault, random};
use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use zeroize::Zeroizing;

const PURPOSE: &[u8] = b"Agentdrome\0accounts.vault.key\0macos.user-keychain\0v1\0";
const SIZE: usize = PURPOSE.len() + 16;
const INVALID: &str = "invalid macOS account vault reference";
const MISSING: &str = "macOS account vault unavailable, restore its original marker and keychain";
type Key = Zeroizing<[u8; 32]>;

trait Store {
    fn add(&self, account: &str, key: &Key) -> Result<()>;
    fn read(&self, account: &str) -> Result<Key>;
    fn discard(&self, account: &str) -> Result<()>;
}

#[cfg(target_os = "macos")]
pub(super) fn load(root: &Path, create: bool) -> Result<Vault> {
    // Unit tests (including registry migrations) never call the real default
    // keychain. The opt-in native test injects a disposable keychain instead.
    #[cfg(test)]
    return tests::MEMORY.with(|store| load_with(root, create, store));
    #[cfg(not(test))]
    load_with(root, create, &keychain::Keychain::default())
}

fn reference(root: &Path, id: Uuid) -> Result<String> {
    use std::fmt::Write;
    // Publishing only the random ID on disk prevents a copied marker from
    // selecting another registry's key. Bind to the original canonical home.
    let canonical = root.canonicalize()?;
    let mut account = id.to_string();
    account.push('-');
    for byte in digest(&SHA256, canonical.as_os_str().as_encoded_bytes()).as_ref() {
        write!(&mut account, "{byte:02x}")?;
    }
    Ok(account)
}

fn open(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn check_file(file: &File) -> Result<()> {
    #[cfg(target_os = "macos")]
    agentdrome_platform::macos::check_private_file(file)?;
    #[cfg(all(test, target_os = "linux"))]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o777 == 0o600,
            INVALID
        );
    }
    Ok(())
}

fn load_with(root: &Path, create: bool, store: &impl Store) -> Result<Vault> {
    ensure!(root.is_absolute(), "vault key path must be absolute");
    #[cfg(target_os = "macos")]
    agentdrome_platform::macos::check_private_dir(root)?;
    let path = root.join("vault.key");
    let mut file = match open(&path) {
        Err(err) if create && err.kind() == ErrorKind::NotFound => {
            provision(root, &path, store)?;
            open(&path)?
        }
        result => result.context(MISSING)?,
    };
    check_file(&file)?;
    ensure!(file.metadata()?.len() == SIZE as u64, INVALID);
    let mut marker = [0; SIZE];
    file.read_exact(&mut marker)?;
    let raw = marker.strip_prefix(PURPOSE).context(INVALID)?;
    let id = Uuid::from_slice(raw)?;
    ensure!(
        id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122,
        INVALID
    );
    let account = reference(root, id)?;
    let bytes = store.read(&account).context(MISSING)?;
    Vault::from_key(bytes.as_ref())
}

fn provision(root: &Path, path: &Path, store: &impl Store) -> Result<()> {
    let id = Uuid::new_v4();
    let account = reference(root, id)?;
    let mut pending = NamedTempFile::new_in(root)?;
    check_file(pending.as_file())?;
    pending.write_all(PURPOSE)?;
    pending.write_all(id.as_bytes())?;
    pending.as_file().sync_all()?;

    let mut key = Key::default();
    random(key.as_mut())?;
    store.add(&account, &key)?;
    let publish = || -> Result<()> {
        // Never publish a reference before validating a fresh read from
        // the same keychain. Use the existing AEAD roundtrip as the probe.
        let sealed = Vault::from_key(key.as_ref())?.seal(&account, "check")?;
        let loaded = store.read(&account)?;
        Vault::from_key(loaded.as_ref())?.open(&account, &sealed)?;
        pending
            .persist_noclobber(path)
            .context("cannot publish macOS vault reference")?;
        Ok(())
    };
    if let Err(err) = publish() {
        // Only remove the new random item after successful exclusive add.
        // Failed add never authorizes any delete or update.
        store
            .discard(&account)
            .context("cannot discard unpublished macOS keychain item")?;
        return Err(err);
    }
    // The reference is visible now. Even if sync fails, retain its key.
    File::open(root)?.sync_all()?;
    Ok(())
}
