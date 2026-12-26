//! Bounded, non-interactive execution of native CLIs.
use anyhow::{Result, anyhow, bail, ensure};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::{
    env, fs,
    io::{self, Read},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn executable(path: &Path) -> Option<PathBuf> {
    let resolved = path.canonicalize().ok()?;
    let meta = fs::metadata(&resolved).ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(resolved)
}

/// Ignore relative PATH components. A workspace must not select the executable.
pub fn find(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| executable(&dir.join(name)))
}

pub fn detached(cmd: &mut Command) -> Result<Child> {
    cmd.process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| anyhow!("failed to start native application"))
}

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
}

/// A child that inherits stdout from a daemon can leave a pipe open indefinitely.
/// Poll the nonblocking pipe only until its direct child exits; never log raw output.
pub fn run(cmd: &mut Command, limit: Duration) -> Result<Output> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| anyhow!("native executable unavailable"))?;
    let result = collect(&mut child, limit);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn collect(child: &mut Child, limit: Duration) -> Result<Output> {
    let mut stream = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing child output pipe"))?;
    fcntl_setfl(&stream, fcntl_getfl(&stream)? | OFlags::NONBLOCK)?;
    let mut stdout = Vec::new();
    let mut buf = [0; 16384];
    let deadline = Instant::now() + limit;
    loop {
        ensure!(Instant::now() < deadline, "native command timed out");
        // Check exit before draining, ensuring the last write is visible.
        let status = child.try_wait()?;
        match stream.read(&mut buf) {
            Ok(0) => (),
            Ok(n) => {
                ensure!(
                    stdout.len() + n <= 4 * 1024 * 1024,
                    "native output too large"
                );
                stdout.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            _ => bail!("cannot read native command output"),
        }
        if let Some(status) = status {
            return Ok(Output { status, stdout });
        }
        thread::sleep(Duration::from_millis(12));
    }
}

/// A configured binary is authoritative. Never fall back to a real binary when
/// a configured path (e.g. an isolated deployment or test bin) is unavailable.
pub fn configured(name: &str, key: &str) -> Option<PathBuf> {
    match env::var_os(key) {
        Some(value) => {
            let path = Path::new(&value);
            if !path.is_absolute() {
                return None;
            }
            executable(path)
        }
        None => find(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_is_bounded_even_when_child_stalls() {
        let output = run(
            Command::new("/bin/sh").args(["-c", "printf done; exit 7"]),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(output.stdout, b"done");
        assert_eq!(output.status.code(), Some(7));
        let result = run(
            Command::new("/bin/sleep").arg("5"),
            Duration::from_millis(30),
        );
        assert!(result.is_err());
    }
}
