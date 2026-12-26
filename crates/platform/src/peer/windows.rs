use crate::windows_identity::child_user_matches;
use std::{
    io::{self, ErrorKind},
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle},
    process::{self, Child},
    ptr::null_mut,
};
use windows_sys::Win32::System::Pipes::{
    GetNamedPipeClientProcessId, GetNamedPipeInfo, GetNamedPipeServerProcessId, PIPE_SERVER_END,
    PeekNamedPipe,
};

/// Verify the current client of a local, single-instance named pipe.
///
/// The parent must create and exclusively own a readable server end, setting
/// FILE_FLAG_FIRST_PIPE_INSTANCE and PIPE_REJECT_REMOTE_CLIENTS at creation.
/// GetNamedPipeInfo does not expose the latter flag. Do not accept a handle
/// supplied by the client. Do not reconnect or share the server while checking
/// or using the connection. Repeat this check for each new connection.
///
/// The child must be the live handle retained from Command::spawn. No process
/// is opened by PID. This is a snapshot of the endpoint IDs and primary token
/// user. It neither authorizes requests nor guarantees subsequent I/O.
pub fn verify_child(child: &mut Child, pipe: &impl AsHandle) -> io::Result<()> {
    let pipe = pipe.as_handle();
    require_live(child)?;
    let expected = (process::id(), child.id());
    if endpoints(pipe)? != expected
        || child_user_matches(child) != Some(true)
        || endpoints(pipe)? != expected
    {
        return Err(denied());
    }
    require_live(child)
}

fn require_live(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Err(denied());
    }
    Ok(())
}

fn denied() -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, "unverified child pipe")
}

fn endpoints(pipe: BorrowedHandle<'_>) -> io::Result<(u32, u32)> {
    let handle = pipe.as_raw_handle();
    let (mut flags, mut count) = (0, 0);
    let (mut server, mut client) = (0, 0);
    // SAFETY: pipe keeps the handle live. All requested outputs are writable,
    // and the unused GetNamedPipeInfo and PeekNamedPipe outputs are optional.
    unsafe {
        if GetNamedPipeInfo(handle, &mut flags, null_mut(), null_mut(), &mut count) == 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & PIPE_SERVER_END == 0 || count != 1 {
            return Err(denied());
        }
        // Endpoint PIDs can outlive a disconnected client. PeekNamedPipe
        // probes for a broken pipe without consuming a message.
        if GetNamedPipeServerProcessId(handle, &mut server) == 0
            || GetNamedPipeClientProcessId(handle, &mut client) == 0
            || PeekNamedPipe(handle, null_mut(), 0, null_mut(), null_mut(), null_mut()) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((server, client))
}

#[cfg(test)]
mod tests;
