//! Check the selected directory without enumerating its contents.
use super::{
    Inspection::{self, *},
    dacl::{self, Grant},
};
use std::{
    fs::OpenOptions,
    mem::offset_of,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_SUCCESS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetSidLengthRequired, INHERITED_ACE,
        IsValidAcl, IsValidSecurityDescriptor, IsValidSid, IsWellKnownSid,
        NO_PROPAGATE_INHERIT_ACE, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SID, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        FILE_ALL_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, READ_CONTROL,
    },
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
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
    let mut raw = null_mut();
    // SAFETY: dir remains open. Request a single descriptor containing both
    // the owner and DACL. No SACL, account lookup or privilege adjustment.
    let result = unsafe {
        GetSecurityInfo(
            dir.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut raw,
        )
    };
    if result != ERROR_SUCCESS || raw.is_null() {
        return None;
    }
    Descriptor(raw).inspect(|owner| {
        // SAFETY: inspect passes the validated owner of its live descriptor.
        unsafe { crate::windows_identity::is_current_user(owner) }
    })
}

// Owner, ACL and all ACEs borrow this one Win32 allocation.
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: a successful GetSecurityInfo or SDDL conversion allocated it.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    fn inspect(&self, matches: impl FnOnce(PSID) -> Option<bool>) -> Option<Inspection> {
        let (mut owner, mut acl) = (null_mut(), null_mut());
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: self owns the OS descriptor. The outputs are writable and
        // none of its interior pointers are retained beyond this call.
        unsafe {
            if IsValidSecurityDescriptor(self.0) == 0
                || GetSecurityDescriptorOwner(self.0, &mut owner, &mut defaulted) == 0
                || owner.is_null()
                || IsValidSid(owner) == 0
            {
                return None;
            }
            if !matches(owner)? {
                return Some(OwnerMismatch);
            }
            if GetSecurityDescriptorDacl(self.0, &mut present, &mut acl, &mut defaulted) == 0 {
                return Some(OwnerMatchAclUnverified);
            }
            if present == 0 || acl.is_null() {
                return Some(OwnerMatchDaclUnrestricted);
            }
            if IsValidAcl(acl) == 0 {
                return Some(OwnerMatchAclUnverified);
            }
            let entries = (0..u32::from((*acl).AceCount)).map(|index| grant(acl, owner, index));
            Some(dacl::classify(entries))
        }
    }
}

/// Only ordinary effective allows with a single, complete SID are understood.
/// The caller holds an OS-validated ACL and owner for the entire call.
unsafe fn grant(acl: *const ACL, owner: PSID, index: u32) -> Option<Grant> {
    const FLAGS: u32 =
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | NO_PROPAGATE_INHERIT_ACE | INHERITED_ACE;
    const RIGHTS: u32 =
        FILE_ALL_ACCESS | GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE;
    let mut raw = null_mut();
    // SAFETY: GetAce locates the entry within the valid ACL. Validate the
    // fixed prefix, size and variable SID before any SID comparisons.
    unsafe {
        if GetAce(acl, index, &mut raw) == 0 || raw.is_null() {
            return None;
        }
        let ace = raw.cast::<ACCESS_ALLOWED_ACE>();
        let offset = raw.addr().checked_sub(acl.addr())?;
        let remaining = usize::from((*acl).AclSize).checked_sub(offset)?;
        const SID_START: usize = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        if !ace.is_aligned() || remaining < SID_START + size_of::<SID>() {
            return None;
        }
        let header = (*ace).Header;
        let len = usize::from(header.AceSize);
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
            || u32::from(header.AceFlags) & !FLAGS != 0
            || len > remaining
            || len < SID_START + size_of::<SID>()
            || (*ace).Mask == 0
            || (*ace).Mask & !RIGHTS != 0
        {
            return None;
        }
        let sid = raw.byte_add(SID_START);
        let count = (*sid.cast::<SID>()).SubAuthorityCount;
        if GetSidLengthRequired(count) as usize != len - SID_START || IsValidSid(sid) == 0 {
            return None;
        }
        Some(if EqualSid(sid, owner) != 0 {
            Grant::Owner
        } else if IsWellKnownSid(sid, WinLocalSystemSid) != 0 {
            Grant::System
        } else {
            Grant::Other
        })
    }
}

#[cfg(test)]
mod tests;
