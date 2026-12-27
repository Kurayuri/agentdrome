//! Check the selected directory without enumerating its contents.
use super::{
    Inspection::{self, *},
    dacl::{self, Grant},
};
use crate::windows_acl::{Descriptor, Trustee, allow};
use std::{
    fs::OpenOptions,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::{
    Security::{INHERIT_ONLY_ACE, PSID},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, READ_CONTROL,
    },
};

pub(super) fn permissions(path: &Path) -> Option<Inspection> {
    let dir = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    // Check the type and the owner on the same handle. If the leaf changed
    // after the initial path walk, never follow a new junction or symlink.
    let meta = dir.metadata().ok()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return None;
    }
    classify(&Descriptor::read(&dir).ok()?, |owner| {
        // SAFETY: classify passes the validated owner of its live descriptor.
        unsafe { crate::windows_identity::is_current_user(owner) }
    })
}

fn classify(
    descriptor: &Descriptor,
    matches: impl FnOnce(PSID) -> Option<bool>,
) -> Option<Inspection> {
    let owner = descriptor.owner()?;
    if !matches(owner)? {
        return Some(OwnerMismatch);
    }
    let acl = match descriptor.dacl() {
        Ok(Some(acl)) => acl,
        Ok(None) => return Some(OwnerMatchDaclUnrestricted),
        Err(_) => return Some(OwnerMatchAclUnverified),
    };
    let entries = (0..acl.len()).map(|index| {
        // SAFETY: the validated ACL and SID borrow descriptor for the full call.
        let entry = unsafe { allow(&acl, owner, index) }?;
        if entry.flags & INHERIT_ONLY_ACE != 0 {
            return None;
        }
        Some(match entry.trustee {
            Trustee::User => Grant::Owner,
            Trustee::System => Grant::System,
            // Inspection describes a potential private root, where only
            // the actual user SID and SYSTEM are allowed.
            Trustee::Administrators | Trustee::OwnerRights | Trustee::Other => Grant::Other,
        })
    });
    Some(dacl::classify(entries))
}

#[cfg(test)]
mod tests;
