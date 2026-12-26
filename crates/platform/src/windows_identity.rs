//! TokenUser comparisons for live handles held by our caller.
//! No user lookup, PID-based process opening, ACL query or privilege changes.
use std::{
    fs::File,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HANDLE, LocalFree},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        EqualSid, GetTokenInformation, IsValidSid, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

// TokenUser's SID follows the aligned TOKEN_USER in the same output buffer.
#[repr(C)]
struct UserBuffer {
    token: TOKEN_USER,
    sid: [u8; SECURITY_MAX_SID_SIZE as usize],
}

// The SID pointer points inside the buffer. Keep its address stable when
// returning it to the comparison sites, even if the Box itself is moved.
fn token_user(process: HANDLE) -> Option<Box<UserBuffer>> {
    let mut raw = null_mut();
    // SAFETY: the caller holds the process handle; raw is writable.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 || raw.is_null() {
        return None;
    }
    // SAFETY: the new token handle is owned here and closed exactly once.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buffer = Box::new(UserBuffer {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    });
    let mut written = 0;
    // SAFETY: buffer is aligned, writable and stays in place until EqualSid.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut *buffer).cast(),
            size_of::<UserBuffer>() as u32,
            &mut written,
        )
    };
    if ok == 0 || (written as usize) < size_of::<TOKEN_USER>() {
        return None;
    }
    let sid = buffer.token.User.Sid;
    // SAFETY: TokenUser succeeded and its output buffer is live.
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return None;
    }
    Some(buffer)
}

fn current_user() -> Option<Box<UserBuffer>> {
    // SAFETY: the current-process pseudo-handle is valid for this call.
    token_user(unsafe { GetCurrentProcess() })
}

pub(crate) fn child_user_matches(child: &Child) -> Option<bool> {
    let current = current_user()?;
    let other = token_user(child.as_raw_handle())?;
    // SAFETY: both SIDs were validated and both buffers are live.
    Some(unsafe { EqualSid(current.token.User.Sid, other.token.User.Sid) } != 0)
}

// The owner SID points into this allocation. Only the descriptor is freed.
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: a successful GetSecurityInfo returned this allocation.
        unsafe { LocalFree(self.0) };
    }
}

pub(crate) fn directory_owner_matches(dir: &File) -> Option<bool> {
    let current = current_user()?;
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
    let user = current.token.User.Sid;
    // SAFETY: both SIDs belong to the live API output buffers above.
    unsafe {
        if owner.is_null() || IsValidSid(owner) == 0 {
            return None;
        }
        Some(EqualSid(owner, user) != 0)
    }
}
