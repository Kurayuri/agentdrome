//! Handle-bound Windows ACL decoding shared by diagnostics and state storage.
//! No account lookup or privilege adjustment. ACLs are copied from the OS once.
use anyhow::{Result, ensure};
use std::{
    fs::File, io, marker::PhantomData, mem::offset_of, os::windows::io::AsRawHandle, ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_SUCCESS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_FILE_OBJECT,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
        GetSidLengthRequired, INHERIT_ONLY_ACE, INHERITED_ACE, IsValidAcl,
        IsValidSecurityDescriptor, IsValidSid, IsWellKnownSid, NO_PROPAGATE_INHERIT_ACE,
        OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_DACL_PROTECTED, SID, WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid,
        WinLocalSystemSid,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
};

pub(crate) struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: a successful GetSecurityInfo or SDDL conversion allocated it.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    pub(crate) fn read(file: &File) -> Result<Self> {
        let mut raw = null_mut();
        // SAFETY: file remains open and raw is writable. Owner, DACL and ACEs
        // all borrow this one Win32 allocation.
        let result = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut raw,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32).into());
        }
        ensure!(!raw.is_null(), "missing Windows descriptor");
        Ok(Self(raw))
    }

    pub(crate) fn from_sddl(text: &str) -> Result<Self> {
        let sddl: Vec<_> = text.encode_utf16().chain([0]).collect();
        let mut raw = null_mut();
        // SAFETY: the SDDL is NUL-terminated. Win32 writes a new allocation.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                null_mut(),
            )
        };
        if ok == 0 || raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(raw))
    }

    pub(crate) fn as_raw(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }

    pub(crate) fn owner(&self) -> Option<PSID> {
        let mut owner = null_mut();
        let mut defaulted = 0;
        // SAFETY: owner is checked and points into the live descriptor.
        unsafe {
            if IsValidSecurityDescriptor(self.0) == 0
                || GetSecurityDescriptorOwner(self.0, &mut owner, &mut defaulted) == 0
                || owner.is_null()
                || IsValidSid(owner) == 0
            {
                return None;
            }
        }
        Some(owner)
    }

    pub(crate) fn protected(&self) -> bool {
        let (mut control, mut revision) = (0, 0);
        // SAFETY: self owns the descriptor, both outputs are writable.
        unsafe {
            GetSecurityDescriptorControl(self.0, &mut control, &mut revision) != 0
                && control & SE_DACL_PROTECTED != 0
        }
    }

    /// A missing or null DACL grants unrestricted access. An empty DACL does not.
    pub(crate) fn dacl(&self) -> Result<Option<AccessList<'_>>> {
        let mut acl = null_mut();
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: the OS validates this allocation. The returned ACL borrows self.
        unsafe {
            ensure!(
                GetSecurityDescriptorDacl(self.0, &mut present, &mut acl, &mut defaulted) != 0,
                "cannot read Windows DACL"
            );
            if present == 0 || acl.is_null() {
                return Ok(None);
            }
            ensure!(IsValidAcl(acl) != 0, "invalid Windows DACL");
            Ok(Some(AccessList(acl, PhantomData)))
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Trustee {
    User,
    System,
    Administrators,
    OwnerRights,
    Other,
}

/// # Safety
/// The supplied SIDs must be valid and live for this call.
pub(crate) unsafe fn trustee(sid: PSID, user: PSID) -> Trustee {
    // SAFETY: both inputs have been checked by their respective callers.
    unsafe {
        if EqualSid(sid, user) != 0 {
            Trustee::User
        } else if IsWellKnownSid(sid, WinLocalSystemSid) != 0 {
            Trustee::System
        } else if IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0 {
            Trustee::Administrators
        } else if IsWellKnownSid(sid, WinCreatorOwnerRightsSid) != 0 {
            Trustee::OwnerRights
        } else {
            Trustee::Other
        }
    }
}

pub(crate) struct Allow {
    pub(crate) trustee: Trustee,
    pub(crate) flags: u32,
    pub(crate) mask: u32,
}

// An ACL is variable length. Keep the original Win32 pointer rather than
// narrowing it to a Rust reference whose extent is only the fixed header.
pub(crate) struct AccessList<'a>(*const ACL, PhantomData<&'a Descriptor>);
impl AccessList<'_> {
    pub(crate) fn len(&self) -> u32 {
        // SAFETY: the descriptor and its validated ACL are still live.
        unsafe { u32::from((*self.0).AceCount) }
    }
}

/// Decode only ordinary allow entries with a single, complete SID.
/// # Safety
/// The caller holds a validated ACL and reference SID for the entire call.
pub(crate) unsafe fn allow(acl: &AccessList<'_>, user: PSID, index: u32) -> Option<Allow> {
    const FLAGS: u32 = OBJECT_INHERIT_ACE
        | CONTAINER_INHERIT_ACE
        | NO_PROPAGATE_INHERIT_ACE
        | INHERITED_ACE
        | INHERIT_ONLY_ACE;
    const RIGHTS: u32 =
        FILE_ALL_ACCESS | GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE;
    let acl = acl.0;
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
        let flags = u32::from(header.AceFlags);
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
            || flags & !FLAGS != 0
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
        Some(Allow {
            trustee: trustee(sid, user),
            flags,
            mask: (*ace).Mask,
        })
    }
}
