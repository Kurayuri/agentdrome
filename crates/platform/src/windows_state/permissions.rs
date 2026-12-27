use crate::{
    windows_acl::{Descriptor, Trustee, allow, trustee},
    windows_identity::UserToken,
};
use anyhow::{Context, Result, ensure};
use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree},
    Security::{
        Authorization::ConvertSidToStringSidW, CONTAINER_INHERIT_ACE, INHERIT_ONLY_ACE,
        INHERITED_ACE, OBJECT_INHERIT_ACE,
    },
    Storage::FileSystem::{
        DELETE, FILE_ALL_ACCESS, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA,
        WRITE_DAC, WRITE_OWNER,
    },
};

pub(super) fn sid_string(user: &UserToken) -> Result<String> {
    let mut raw = null_mut();
    // SAFETY: user owns the validated SID. ConvertSidToStringSidW allocates a
    // NUL-terminated string which we copy and release without retaining it.
    let text = unsafe {
        if ConvertSidToStringSidW(user.sid(), &mut raw) == 0 || raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let mut length = 0;
        while *raw.add(length) != 0 {
            length += 1;
        }
        let s = OsString::from_wide(std::slice::from_raw_parts(raw, length));
        LocalFree(raw.cast());
        s
    };
    text.into_string()
        .map_err(|_| anyhow::anyhow!("invalid Windows SID"))
}

pub(super) fn private_descriptor(user: &UserToken) -> Result<Descriptor> {
    let sid = sid_string(user)?;
    Descriptor::from_sddl(&format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Ancestor,
    Home,
    Directory,
    File,
}

/// This is a structural allow-list, not an effective-access calculation.
/// The user owns the protected root. Elevated processes may have Administrators
/// as default owner on descendants. Their DACL must still be per-user.
pub(super) fn verify(descriptor: &Descriptor, user: &UserToken, kind: Kind) -> Result<()> {
    let owner = descriptor.owner().context("missing Windows owner")?;
    // SAFETY: both SIDs have been validated and are still live.
    let principal = unsafe { trustee(owner, user.sid()) };
    let owned = match kind {
        Kind::Ancestor => matches!(
            principal,
            Trustee::User | Trustee::System | Trustee::Administrators
        ),
        Kind::Home => principal == Trustee::User && descriptor.protected(),
        Kind::Directory | Kind::File => {
            matches!(principal, Trustee::User | Trustee::Administrators)
        }
    };
    ensure!(
        owned,
        "untrusted Windows owner or unprotected node root; use a new private --home"
    );
    let acl = descriptor
        .dacl()?
        .context("Windows directory lacks an access list")?;
    let mut user_access = false;
    for index in 0..acl.len() {
        // SAFETY: the validated ACL and token SID both outlive this loop.
        let entry =
            unsafe { allow(&acl, user.sid(), index) }.context("unsupported Windows access rule")?;
        if kind == Kind::Ancestor {
            // A directory above the protected ACL boundary may be readable.
            // Reject untrusted authority to replace it or redirect a child.
            const UNSAFE: u32 = WRITE_DAC
                | WRITE_OWNER
                | DELETE
                | FILE_DELETE_CHILD
                | FILE_WRITE_ATTRIBUTES
                | FILE_WRITE_EA
                | GENERIC_WRITE
                | GENERIC_ALL;
            // OWNER RIGHTS (S-1-3-4) names the verified owner of this
            // object. It is not a valid owner in its own right and cannot
            // substitute for the user's SID inside the protected node.
            ensure!(
                entry.flags & INHERIT_ONLY_ACE != 0
                    || matches!(
                        entry.trustee,
                        Trustee::User
                            | Trustee::Administrators
                            | Trustee::System
                            | Trustee::OwnerRights
                    )
                    || entry.mask & UNSAFE == 0,
                "shared Windows node ancestor"
            );
            continue;
        }
        // Only the caller and SYSTEM. Directories must pass these rules on
        // to all files and subdirectories, including new plugin databases.
        let flags = entry.flags & !INHERITED_ACE;
        let expected = if kind == Kind::File {
            0
        } else {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        };
        ensure!(
            matches!(entry.trustee, Trustee::User | Trustee::System)
                && entry.mask == FILE_ALL_ACCESS
                && flags == expected,
            "unexpected Windows node access rule"
        );
        user_access |= entry.trustee == Trustee::User;
    }
    ensure!(
        kind == Kind::Ancestor || user_access,
        "missing Windows user access"
    );
    Ok(())
}
