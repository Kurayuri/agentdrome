//! Linux process ownership, per-generation launch configuration and teardown.
//! Only the parent can choose the executable, data directory and signal target.
use super::{updates, wire};
use agentdrome_contracts::Role;
use anyhow::{Context, Result};
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs::{File, TryLockError},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    net::UnixListener,
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Deployment {
    pub home: PathBuf,
    pub port: u16,
    pub peers: Option<SocketAddr>,
    pub web: Option<PathBuf>,
    pub background: bool,
}

pub(super) struct Process {
    pub(super) child: Child,
    pub(super) pid: u32,
    pub(super) listener: UnixListener,
    pub(super) generation: Uuid,
    pub(super) ready: bool,
    pub(super) health: Option<updates::Health>,
}

impl Deployment {
    /// Only an independently verified release can replace the original
    /// installation. Ordinary requests cannot name an executable.
    pub(super) fn spawn(
        &self,
        role: Option<Role>,
        name: Option<&str>,
        program: Option<updates::Program>,
    ) -> Result<Process> {
        let generation = Uuid::new_v4();
        let listener = wire::bind(generation)?;
        let (executable, web, home) = if let Some(build) = program {
            (
                build.source.join("agentdrome"),
                Some(build.source.join("web")),
                build.trial.unwrap_or_else(|| self.home.clone()),
            )
        } else {
            (
                PathBuf::from("/proc/self/exe"),
                self.web.clone(),
                self.home.clone(),
            )
        };
        let mut command = Command::new(executable);
        // Trial plugin discovery sees only the detached recovery copy.
        // No deployed home, account locations or production environment
        // overrides are inherited by the isolated admission process.
        if home != self.home {
            command
                .env_clear()
                .env("HOME", &home)
                .env("AGENTDROME_HOME", &home)
                .env("TMPDIR", &home)
                .env("LANG", "C.UTF-8");
        }
        command
            .arg("--home")
            .arg(home)
            .arg("serve")
            .arg("--management-channel")
            .arg(generation.to_string())
            .arg("--port")
            .arg(self.port.to_string());
        if let Some(addr) = self.peers {
            command.arg("--peer-listen").arg(addr.to_string());
        }
        if let Some(web) = web {
            command.arg("--web-dir").arg(web);
        }
        if let Some(role) = role {
            command.arg("--role").arg(match role {
                Role::Standalone => "standalone",
                Role::Node => "node",
                Role::Hub => "hub",
            });
        }
        if let Some(name) = name {
            command.arg("--name").arg(name);
        }
        let child = command.stdin(Stdio::null()).kill_on_drop(true).spawn()?;
        let pid = child.id().context("missing child PID")?;
        Ok(Process {
            child,
            pid,
            listener,
            generation,
            ready: false,
            health: None,
        })
    }
}

impl Process {
    pub(super) async fn stop(mut self) -> Result<()> {
        // Close queued status checks before draining HTTP. If this listener
        // stays open a child can wait on its parent while we wait on it.
        drop(self.listener);
        if self.child.try_wait()?.is_none() {
            // The child handle has not been reaped. No operator-supplied PID
            // or historical PID from a file is ever used for signaling.
            let pid = Pid::from_raw(self.pid.try_into()?).context("invalid child PID")?;
            let _ = kill_process(pid, Signal::TERM);
            match timeout(Duration::from_secs(5), self.child.wait()).await {
                Ok(result) => {
                    result?;
                }
                Err(_) => self.child.kill().await?,
            }
        }
        Ok(())
    }
}

pub(super) async fn take_ownership(directory: &Path, background: bool) -> Result<File> {
    let lock = File::open(directory)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if background && Instant::now() < deadline => {
                // Type=exec can now acknowledge the process. Only after that
                // will the foreground manager drain and release ownership.
                sleep(Duration::from_millis(100)).await;
            }
            Err(error) => return Err(error).context("a supervisor already owns this home"),
        }
    }
}
