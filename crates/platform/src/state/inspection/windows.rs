//! Compare the selected directory's owner with this process's TokenUser.
//! No account lookup, ACL query, directory enumeration or privilege changes.
use std::{
    fs::{File, OpenOptions},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        EqualSid, GetTokenInformation, IsValidSid, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, READ_CONTROL,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub(super) fn owner_matches(path: &Path) -> Option<bool> {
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
    compare(&dir)
}

// The owner SID points into this allocation. Only the descriptor is freed.
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: a successful GetSecurityInfo returned this allocation.
        unsafe { LocalFree(self.0) };
    }
}

// TokenUser's SID follows the aligned TOKEN_USER in the same output buffer.
#[repr(C)]
struct UserBuffer {
    token: TOKEN_USER,
    sid: [u8; SECURITY_MAX_SID_SIZE as usize],
}

fn compare(dir: &File) -> Option<bool> {
    let mut raw = null_mut();
    // SAFETY: the pseudo-handle denotes this process, and raw is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 || raw.is_null()
    {
        return None;
    }
    // SAFETY: the new token handle is owned here and closed exactly once.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buffer = UserBuffer {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut written = 0;
    // SAFETY: buffer is aligned, writable and stays in place until EqualSid.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut buffer).cast(),
            size_of::<UserBuffer>() as u32,
            &mut written,
        )
    };
    if ok == 0 || (written as usize) < size_of::<TOKEN_USER>() {
        return None;
    }
    let mut owner = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: dir remains open. Only the two requested outputs are non-null.
    let result = unsafe {
        GetSecurityInfo(
            dir.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS || descriptor.is_null() {
        return None;
    }
    let _descriptor = Descriptor(descriptor);
    let user = buffer.token.User.Sid;
    // SAFETY: both SIDs belong to the live API output buffers above.
    unsafe {
        if owner.is_null() || user.is_null() || IsValidSid(owner) == 0 || IsValidSid(user) == 0 {
            return None;
        }
        Some(EqualSid(owner, user) != 0)
    }
}
