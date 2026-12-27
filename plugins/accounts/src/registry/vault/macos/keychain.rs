//! A command-line plugin can run without application entitlements. Use the
//! file-based user Keychain via SecItem, explicitly limiting every operation
//! to one keychain. See Apple's TN3137, "On Mac keychain APIs and implementations".
use super::{Key, Store};
use anyhow::{Result, ensure};
use core_foundation_sys::{
    array::{CFArrayCreate, kCFTypeArrayCallBacks},
    base::{Boolean, CFGetTypeID, CFRange, CFRelease, CFTypeRef, OSStatus},
    data::{CFDataCreate, CFDataGetBytes, CFDataGetLength, CFDataGetTypeID},
    dictionary::{
        CFDictionaryCreate, CFDictionaryRef, kCFTypeDictionaryKeyCallBacks,
        kCFTypeDictionaryValueCallBacks,
    },
    number::kCFBooleanTrue,
    string::{CFStringCreateWithBytes, kCFStringEncodingUTF8},
};
use std::{cell::OnceCell, ptr};

const SERVICE: &str = "org.agentdrome.accounts.vault.v1";

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFTypeRef;
    static kSecClassGenericPassword: CFTypeRef;
    static kSecAttrAccount: CFTypeRef;
    static kSecAttrService: CFTypeRef;
    static kSecUseKeychain: CFTypeRef;
    static kSecMatchSearchList: CFTypeRef;
    static kSecValueData: CFTypeRef;
    static kSecReturnData: CFTypeRef;
    fn SecKeychainSetUserInteractionAllowed(allowed: Boolean) -> OSStatus;
    #[cfg(not(test))]
    fn SecKeychainCopyDomainDefault(domain: u32, keychain: *mut CFTypeRef) -> OSStatus;
    fn SecItemAdd(item: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

// Own exactly one Create/Copy reference. CF container callbacks retain
// the objects they reference so temporary inputs can be dropped safely.
struct Owned(CFTypeRef);

impl Owned {
    fn checked(value: CFTypeRef) -> Result<Self> {
        ensure!(!value.is_null(), "macOS Keychain returned no object");
        Ok(Self(value))
    }

    fn text(value: &str) -> Result<Self> {
        // SAFETY: value is valid UTF-8 and remains borrowed until copied.
        Self::checked(unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                value.as_ptr(),
                value.len().try_into()?,
                kCFStringEncodingUTF8,
                0,
            )
            .cast()
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: checked non-null Create/Copy result, released once.
        unsafe { CFRelease(self.0) };
    }
}

fn status(code: OSStatus) -> Result<()> {
    ensure!(
        code == 0,
        "macOS Keychain operation unavailable (OSStatus {code})"
    );
    Ok(())
}

fn disallow_interaction() -> Result<()> {
    // SAFETY: process-wide preference for this dedicated plugin. A denied
    // access, missing item or locked keychain must never prompt or retry.
    status(unsafe { SecKeychainSetUserInteractionAllowed(0) })
}

#[derive(Default)]
pub(super) struct Keychain {
    selected: OnceCell<Owned>,
}

enum Operation<'a> {
    Add(&'a Key),
    Read,
    Discard,
}

impl Keychain {
    fn handle(&self) -> Result<&Owned> {
        // Defer selection until all directory and marker checks passed.
        // A readback must use the exact keychain where the item was added.
        #[cfg(not(test))]
        if self.selected.get().is_none() {
            disallow_interaction()?;
            let mut selected = ptr::null();
            // SAFETY: kSecPreferencesDomainUser = 0. This is a writable out
            // pointer. Never search the other keychains or the system.
            status(unsafe { SecKeychainCopyDomainDefault(0, &mut selected) })?;
            ensure!(
                self.selected.set(Owned::checked(selected)?).is_ok(),
                "keychain selection changed"
            );
        }
        self.selected
            .get()
            .ok_or_else(|| anyhow::anyhow!("no macOS keychain selected"))
    }

    fn query(&self, account: &str, op: Operation<'_>) -> Result<Owned> {
        let handle = self.handle()?;
        let service = Owned::text(SERVICE)?;
        let name = Owned::text(account)?;
        // SAFETY: only framework-provided constants or live owned references
        // enter this dictionary. Each Create call copies or retains its
        // inputs, including the one keychain in kSecMatchSearchList.
        unsafe {
            let mut keys = vec![kSecClass, kSecAttrService, kSecAttrAccount];
            let mut values = vec![kSecClassGenericPassword, service.0, name.0];
            let extra;
            match op {
                Operation::Add(key) => {
                    extra = Owned::checked(
                        CFDataCreate(ptr::null(), key.as_ptr(), key.len().try_into()?).cast(),
                    )?;
                    keys.extend([kSecUseKeychain, kSecValueData]);
                    values.extend([handle.0, extra.0]);
                }
                Operation::Read | Operation::Discard => {
                    extra = Owned::checked(
                        CFArrayCreate(ptr::null(), &handle.0, 1, &kCFTypeArrayCallBacks).cast(),
                    )?;
                    keys.push(kSecMatchSearchList);
                    values.push(extra.0);
                    if matches!(op, Operation::Read) {
                        keys.push(kSecReturnData);
                        values.push(kCFBooleanTrue.cast());
                    }
                }
            }
            ensure!(keys.len() == values.len(), "invalid Keychain query");
            Owned::checked(
                CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    keys.len().try_into()?,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                )
                .cast(),
            )
        }
    }
}

impl Store for Keychain {
    fn add(&self, account: &str, key: &Key) -> Result<()> {
        let query = self.query(account, Operation::Add(key))?;
        // SAFETY: query is a live CFDictionary. No result data requested.
        status(unsafe { SecItemAdd(query.0.cast(), ptr::null_mut()) })
    }

    fn read(&self, account: &str) -> Result<Key> {
        let query = self.query(account, Operation::Read)?;
        let mut result = ptr::null();
        // SAFETY: live CFDictionary and writable out pointer. CopyMatching
        // defaults to a single result, validated below before dereference.
        status(unsafe { SecItemCopyMatching(query.0.cast(), &mut result) })?;
        let data = Owned::checked(result)?;
        let mut key = Key::default();
        let count = key.len().try_into()?;
        // SAFETY: the runtime type and exact output size are both checked.
        unsafe {
            ensure!(
                CFGetTypeID(data.0) == CFDataGetTypeID() && CFDataGetLength(data.0.cast()) == count,
                "invalid macOS Keychain item"
            );
            CFDataGetBytes(data.0.cast(), CFRange::init(0, count), key.as_mut_ptr());
        }
        Ok(key)
    }

    fn discard(&self, account: &str) -> Result<()> {
        let query = self.query(account, Operation::Discard)?;
        // SAFETY: live dictionary restricted by class, keychain, fixed
        // service and the exact new account id that this process created.
        status(unsafe { SecItemDelete(query.0.cast()) })
    }
}

#[cfg(test)]
mod isolated;
