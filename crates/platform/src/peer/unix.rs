use std::{io, os::unix::net::UnixStream, process::Child};

/// Verify a freshly accepted stream before exchanging application data.
/// The kernel identifies the process at connection time. Keep the original
/// child handle for both liveness checks, including on a failed lookup.
///
/// An idle peer is valid. A reported hangup or end of input (including
/// peer write shutdown) is rejected even if bytes remain queued. This
/// snapshot cannot guarantee the peer will read or keep the socket open.
pub fn verify_child(child: &mut Child, stream: &UnixStream) -> io::Result<()> {
    running(child)?;
    let result = check_peer(child, stream);
    running(child)?;
    result
}

fn running(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Err(io::ErrorKind::NotConnected.into());
    }
    Ok(())
}

fn check_peer(child: &Child, stream: &UnixStream) -> io::Result<()> {
    // UnixStream can be constructed from an arbitrary owned descriptor.
    // Check the bound server endpoint and connection before reading credentials.
    if stream.local_addr()?.is_unnamed() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    stream.peer_addr()?;
    if !matches_child(child, stream)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if disconnected(stream)? {
        return Err(io::ErrorKind::NotConnected.into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn matches_child(child: &Child, stream: &UnixStream) -> io::Result<bool> {
    use rustix::{
        net::{AddressFamily, SocketType, sockopt},
        process::geteuid,
    };
    if sockopt::socket_type(stream)? != SocketType::STREAM
        || sockopt::socket_domain(stream)? != AddressFamily::UNIX
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let peer = sockopt::socket_peercred(stream)?;
    Ok(peer.uid == geteuid() && u32::try_from(peer.pid.as_raw_pid()) == Ok(child.id()))
}

#[cfg(target_os = "linux")]
fn disconnected(stream: &UnixStream) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut events = [PollFd::new(stream, PollFlags::RDHUP)];
    poll(&mut events, Some(&Timespec::default()))?;
    Ok(events[0]
        .revents()
        .intersects(PollFlags::RDHUP | PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL))
}

#[cfg(target_os = "macos")]
fn matches_child(child: &Child, stream: &UnixStream) -> io::Result<bool> {
    use std::os::fd::AsRawFd;

    fn option(
        stream: &UnixStream,
        level: libc::c_int,
        key: libc::c_int,
    ) -> io::Result<libc::c_int> {
        let mut value: libc::c_int = 0;
        let expected = size_of::<libc::c_int>() as libc::socklen_t;
        let mut len = expected;
        // SAFETY: both Darwin options below return a single int. The socket
        // remains borrowed and both output pointers refer to live storage.
        let status = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                level,
                key,
                (&raw mut value).cast(),
                &mut len,
            )
        };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        if len != expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    }

    if option(stream, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut uid = libc::uid_t::MAX;
    let mut gid = libc::gid_t::MAX;
    // SAFETY: the stream stays open and each output has its declared type.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let pid: libc::pid_t = option(stream, libc::SOL_LOCAL, libc::LOCAL_PEERPID)?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    Ok(uid == unsafe { libc::geteuid() } && u32::try_from(pid) == Ok(child.id()))
}

#[cfg(target_os = "macos")]
fn disconnected(stream: &UnixStream) -> io::Result<bool> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    // EV_EOF can accompany pending data. Peeking at the first byte would
    // miss that case. This private queue only observes the borrowed stream.
    // SAFETY: kqueue takes no arguments, returning a new descriptor or -1.
    let raw = unsafe { libc::kqueue() };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: we hold the only reference to the new descriptor.
    let queue = unsafe { OwnedFd::from_raw_fd(raw) };
    let change = libc::kevent {
        ident: stream.as_raw_fd() as libc::uintptr_t,
        filter: libc::EVFILT_READ,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    let mut observed = change;
    let now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: both descriptors stay open and each event pointer refers to
    // exactly one live, separate object. A zero timeout never waits for data.
    let count = unsafe { libc::kevent(queue.as_raw_fd(), &change, 1, &mut observed, 1, &now) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(count != 0 && observed.flags & (libc::EV_ERROR | libc::EV_EOF) != 0)
}

#[cfg(test)]
mod tests;
