//! TokenUser comparisons for live handles held by our caller.
//! No user lookup, PID-based process opening, ACL query or privilege changes.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{
        EqualSid, GetTokenInformation, IsValidSid, PSID, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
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

// The inner allocation never moves, even when the caller moves UserToken.
pub(crate) struct UserToken(Box<UserBuffer>);

impl UserToken {
    /// The validated SID lives in this token buffer.
    pub(crate) fn sid(&self) -> PSID {
        self.0.token.User.Sid
    }
}

pub(crate) fn current_user() -> Option<UserToken> {
    // SAFETY: the current-process pseudo-handle is valid for this call.
    token_user(unsafe { GetCurrentProcess() }).map(UserToken)
}

pub(crate) fn child_user_matches(child: &Child) -> Option<bool> {
    let current = current_user()?;
    let other = token_user(child.as_raw_handle())?;
    // SAFETY: both SIDs were validated and both buffers are live.
    Some(unsafe { EqualSid(current.sid(), other.token.User.Sid) } != 0)
}

/// # Safety
/// The supplied SID must be valid and remain live for the entire call.
pub(crate) unsafe fn is_current_user(sid: PSID) -> Option<bool> {
    let current = current_user()?;
    // SAFETY: the caller holds sid and the current user's token buffer is live.
    Some(unsafe { EqualSid(sid, current.sid()) } != 0)
}
