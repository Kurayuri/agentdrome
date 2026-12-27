//! Explicit opt-in only. No selection or lookup of the default keychain.
//! A private disposable keychain is created, addressed explicitly, then deleted.
use super::*;
use crate::registry::vault::{fixture, macos::load_with};
use std::{ffi::CString, os::raw::c_char};
use uuid::Uuid;
use zeroize::Zeroizing;

unsafe extern "C" {
    fn SecKeychainCreate(
        path: *const c_char,
        length: u32,
        password: CFTypeRef,
        prompt: Boolean,
        access: CFTypeRef,
        keychain: *mut CFTypeRef,
    ) -> OSStatus;
    fn SecKeychainDelete(keychain: CFTypeRef) -> OSStatus;
    fn SecKeychainLock(keychain: CFTypeRef) -> OSStatus;
}

#[test]
#[ignore = "explicitly exercise a disposable keychain on a clean macOS test runner"]
fn isolated_keychain_roundtrip() -> Result<()> {
    disallow_interaction()?;
    let dir = fixture()?;
    agentdrome_platform::macos::check_private_dir(dir.path())?;
    let path = CString::new(
        dir.path()
            .join("fixture.keychain-db")
            .as_os_str()
            .as_encoded_bytes(),
    )?;
    let password = Zeroizing::new(Uuid::new_v4().to_string());
    let mut raw = ptr::null();
    // SAFETY: temporary path and random test password live through creation.
    // There is no prompt, default-keychain selection or shell argument.
    status(unsafe {
        SecKeychainCreate(
            path.as_ptr(),
            password.len().try_into()?,
            password.as_ptr().cast(),
            0,
            ptr::null(),
            &mut raw,
        )
    })?;
    let store = Keychain {
        selected: Owned::checked(raw)?.into(),
    };
    let run = || -> Result<()> {
        let root = dir.path();
        let sealed = load_with(root, true, &store)?.seal("item", "synthetic")?;
        let reference = std::fs::read(root.join("vault.key"))?;
        let next = load_with(root, false, &store)?;
        ensure!(*next.open("item", &sealed)? == "synthetic");
        let id = Uuid::new_v4().to_string();
        store.add(&id, &Key::default())?;
        ensure!(store.add(&id, &Key::default()).is_err());
        store.discard(&id)?;
        ensure!(store.read(&id).is_err());
        // SAFETY: only the disposable keychain is locked, never NULL.
        status(unsafe { SecKeychainLock(raw) })?;
        ensure!(load_with(root, true, &store).is_err());
        ensure!(std::fs::read(root.join("vault.key"))? == reference);
        Ok(())
    };
    let result = run();
    // SAFETY: deletes exactly the new test keychain before releasing it.
    status(unsafe { SecKeychainDelete(raw) })?;
    result
}
