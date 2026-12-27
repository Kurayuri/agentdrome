//! Process ownership is checked on discovery and again after opening a pidfd.
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    net::sockopt::socket_peercred,
    process::{Pid, PidfdFlags, Signal, geteuid, pidfd_open, pidfd_send_signal},
};
use std::{
    fs,
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub exe: PathBuf,
    pub start: u64,
}

impl Process {
    pub fn inspect(pid: u32) -> Result<Self> {
        let dir = PathBuf::from(format!("/proc/{pid}"));
        ensure!(
            dir.metadata()?.uid() == geteuid().as_raw(),
            "process belongs to another user"
        );
        let exe = fs::read_link(dir.join("exe"))?;
        let stat = fs::read_to_string(dir.join("stat"))?;
        // The parenthesized comm field may itself contain spaces and ')'.
        let start = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(19))
            .context("missing process start time")?
            .parse()?;
        Ok(Self { pid, exe, start })
    }

    pub fn args(&self) -> Result<Vec<String>> {
        let bytes = fs::read(format!("/proc/{}/cmdline", self.pid))?;
        let fields = bytes
            .split(|b| *b == 0)
            .skip(1)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        ensure!(self.alive(), "process identity changed");
        Ok(fields)
    }

    pub fn alive(&self) -> bool {
        Self::inspect(self.pid).is_ok_and(|current| &current == self)
    }

    pub fn stop(&self) -> Result<()> {
        ensure!(
            self.pid > 1 && self.pid != std::process::id(),
            "invalid stop target"
        );
        let pid = Pid::from_raw(self.pid.try_into()?).context("invalid process ID")?;
        let handle = pidfd_open(pid, PidfdFlags::empty()).context("pidfd unavailable")?;
        ensure!(self.alive(), "process identity changed before stop");
        pidfd_send_signal(handle, Signal::TERM)?;
        let deadline = Instant::now() + Duration::from_secs(6);
        while self.alive() {
            if Instant::now() >= deadline {
                bail!("process is still running after SIGTERM");
            }
            thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }
}

pub fn matching(filter: impl Fn(&Path) -> bool) -> Result<Vec<Process>> {
    let mut matches = Vec::new();
    for entry in fs::read_dir("/proc")?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(exe) = fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        if filter(&exe)
            && let Ok(process) = Process::inspect(pid)
            && process.exe == exe
        {
            matches.push(process);
        }
    }
    Ok(matches)
}

pub fn local_peer(socket: &UnixStream) -> Result<u32> {
    let peer = socket_peercred(socket)?;
    ensure!(peer.uid == geteuid(), "unexpected local server owner");
    Ok(peer.pid.as_raw_pid().try_into()?)
}

/// Only trust a loopback service when its listening socket belongs to the
/// discovered process. Unreadable descriptors leave the identity unverified.
pub fn owns_loopback(process: &Process, port: u16) -> Result<bool> {
    use std::collections::HashSet;
    let table = fs::read_to_string("/proc/net/tcp")?;
    let addr = format!("0100007F:{port:04X}");
    let listeners: HashSet<_> = table
        .lines()
        .filter_map(|line| {
            let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
            (fields.len() > 9 && fields[1] == addr && fields[3] == "0A")
                .then(|| format!("socket:[{}]", fields[9]))
        })
        .collect();
    if listeners.len() != 1 {
        return Ok(false);
    }
    let found = fs::read_dir(format!("/proc/{}/fd", process.pid))?
        .flatten()
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .any(|target| listeners.contains(target.to_string_lossy().as_ref()));
    Ok(found && process.alive())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::Shutdown,
        os::{fd::OwnedFd, unix::process::ExitStatusExt},
        process::{Child, Command, Stdio},
    };

    const TIMEOUT: Duration = Duration::from_secs(5);

    struct Echo {
        child: Child,
        stream: UnixStream,
    }

    impl Echo {
        fn start() -> Result<Self> {
            // The child waits for input instead of expiring while the parent
            // is descheduled. Only the parent's individual I/O is timed.
            let (stream, endpoint) = UnixStream::pair()?;
            stream.set_read_timeout(Some(TIMEOUT))?;
            stream.set_write_timeout(Some(TIMEOUT))?;
            let child = Command::new("/bin/cat")
                .env_clear()
                .stdin(OwnedFd::from(endpoint.try_clone()?))
                .stdout(OwnedFd::from(endpoint))
                .stderr(Stdio::null())
                .spawn()?;
            Ok(Self { child, stream })
        }

        fn round_trip(&mut self, marker: u8) -> Result<()> {
            let mut received = [0];
            self.stream.write_all(&[marker])?;
            self.stream.read_exact(&mut received)?;
            assert_eq!(received, [marker]);
            Ok(())
        }
    }

    impl Drop for Echo {
        fn drop(&mut self) {
            let _ = self.stream.shutdown(Shutdown::Both);
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    #[test]
    fn stale_pid_never_gets_a_signal() -> Result<()> {
        let mut echo = Echo::start()?;
        echo.round_trip(b'a')?;
        let original = Process::inspect(echo.child.id())?;
        let stale = Process {
            start: original.start + 1,
            ..original.clone()
        };
        assert_eq!(
            stale.stop().unwrap_err().to_string(),
            "process identity changed before stop"
        );
        echo.round_trip(b'b')?;
        original.stop()?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = echo.child.try_wait()? {
                assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "test child did not exit");
            thread::sleep(Duration::from_millis(5));
        }
    }
}
