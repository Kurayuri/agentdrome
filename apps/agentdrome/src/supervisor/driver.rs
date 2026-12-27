//! Supervisor run loop. It never opens the host database, imports the
//! distribution, or executes a plugin. Exactly one child owns the home.
use super::{
    model::{Intent, Stage, State, Status, UnitState},
    systemd,
    wire::{self, Reply, Request},
};
use agentdrome_contracts::Role;
use agentdrome_core::{private_dir, write_private};
use agentdrome_platform::files::read_owned;
use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs::{File, TryLockError},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Stdio, id},
    time::Duration,
};
use tokio::{
    net::UnixListener,
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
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

struct Process {
    child: Child,
    pid: u32,
    listener: UnixListener,
    generation: Uuid,
    ready: bool,
}

impl Deployment {
    /// W15 release selection must happen here, in the independent parent,
    /// and only after verification. Ordinary lifecycle requests cannot name
    /// an executable. /proc/self/exe pins even a replaced installation.
    fn spawn(&self, role: Option<Role>, name: Option<&str>) -> Result<Process> {
        let generation = Uuid::new_v4();
        let listener = wire::bind(generation)?;
        let mut command = Command::new("/proc/self/exe");
        command
            .arg("--home")
            .arg(&self.home)
            .arg("serve")
            .arg("--management-channel")
            .arg(generation.to_string())
            .arg("--port")
            .arg(self.port.to_string());
        if let Some(addr) = self.peers {
            command.arg("--peer-listen").arg(addr.to_string());
        }
        if let Some(web) = &self.web {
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
        })
    }

    pub async fn run(mut self, mut role: Option<Role>, mut name: Option<String>) -> Result<()> {
        private_dir(&self.home)?;
        self.home = self.home.canonicalize()?;
        self.web = self.web.map(std::fs::canonicalize).transpose()?;
        let directory = self.home.join("supervisor");
        private_dir(&directory)?;
        let _owner = take_ownership(&directory, self.background).await?;
        let mut driver = Driver::open(self, directory.join("state.json"))?;
        let mut term = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        loop {
            let mut process = driver
                .deployment
                .spawn(role.take(), name.take().as_deref())?;
            let result = tokio::select! {
                _ = term.recv() => Ok(Next::Exit),
                _ = interrupt.recv() => Ok(Next::Exit),
                result = driver.serve(&mut process) => result,
            };
            let was_ready = process.ready;
            process.stop().await?;
            match result? {
                Next::Exit => break,
                Next::Replace => continue,
                Next::Crashed => {
                    // An interrupted application is not permission to replay
                    // the previous operation. Keep a recovery path instead.
                    ensure!(
                        !driver.state.paused && (was_ready || driver.state.latest.is_some()),
                        "supervised service failed to start"
                    );
                    driver.state.paused = true;
                    driver.state.unexpected_exit = Some(agentdrome_contracts::now());
                    driver.pending = None;
                    driver.finish(Stage::Failed)?;
                    driver.persist()?;
                }
            }
        }
        Ok(())
    }
}

impl Process {
    async fn stop(mut self) -> Result<()> {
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

async fn take_ownership(directory: &Path, background: bool) -> Result<File> {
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

enum Next {
    Exit,
    Replace,
    Crashed,
}

#[derive(Clone, Copy)]
struct Pending {
    id: Uuid,
    intent: Intent,
    unit: UnitState,
    deadline: Instant,
}

struct Driver {
    deployment: Deployment,
    journal: PathBuf,
    state: State,
    pending: Option<Pending>,
}

impl Driver {
    fn open(deployment: Deployment, journal: PathBuf) -> Result<Self> {
        let state = if journal.try_exists()? {
            serde_json::from_slice(&read_owned(&journal, 8192)?)?
        } else {
            State::default()
        };
        let mut result = Self {
            deployment,
            journal,
            state,
            pending: None,
        };
        if let Some(r) = result.state.latest
            && !(r.stage == Stage::Switching
                && r.intent == Intent::Background
                && result.deployment.background)
        {
            result.finish(Stage::Interrupted)?;
        }
        Ok(result)
    }

    fn persist(&self) -> Result<()> {
        write_private(&self.journal, &serde_json::to_vec(&self.state)?)
    }

    fn finish(&mut self, stage: Stage) -> Result<()> {
        if let Some(r) = self.state.latest
            && matches!(r.stage, Stage::Accepted | Stage::Switching)
        {
            self.state.update(r.id, r.intent, stage);
            self.persist()?;
        }
        Ok(())
    }

    async fn status(&self, process: &Process) -> Status {
        let mut status = Status {
            manager_pid: Some(id()),
            process_pid: (!self.state.paused).then_some(process.pid),
            maintenance_pid: self.state.paused.then_some(process.pid),
            unexpected_exit: self.state.unexpected_exit,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            unit: systemd::inspect(&self.deployment).await,
            revision: self.state.revision,
            generation: Some(process.generation),
            latest: self.state.latest,
            available: vec![],
        };
        status.available = status.options();
        status
    }

    async fn submit(
        &mut self,
        process: &Process,
        id: Uuid,
        intent: Intent,
        guard: &str,
    ) -> Result<Reply> {
        let status = self.status(process).await;
        if !status.available.contains(&intent) || status.guard()? != guard {
            return Ok(Reply::Conflict);
        }
        self.state.update(id, intent, Stage::Accepted);
        self.persist()?;
        if intent.transition() {
            self.pending = Some(Pending {
                id,
                intent,
                unit: status.unit.state,
                deadline: Instant::now() + Duration::from_secs(10),
            });
        } else if systemd::apply(&self.deployment, intent, status.unit.state)
            .await
            .is_ok()
        {
            self.finish(Stage::Completed)?;
        } else {
            self.finish(Stage::Failed)?;
            return Ok(Reply::Failed);
        }
        Ok(Reply::Ok)
    }

    async fn transition(&mut self, request: Pending) -> Result<Option<Next>> {
        self.pending = None;
        let next = match request.intent {
            Intent::Background => {
                if systemd::apply(&self.deployment, request.intent, request.unit)
                    .await
                    .is_err()
                {
                    self.finish(Stage::Failed)?;
                    return Ok(None);
                }
                Next::Exit
            }
            Intent::Stop | Intent::Start | Intent::Restart => {
                self.state.paused = request.intent == Intent::Stop;
                self.state.unexpected_exit = None;
                Next::Replace
            }
            _ => bail!("unexpected service transition"),
        };
        self.finish(Stage::Switching)?;
        Ok(Some(next))
    }

    async fn serve(&mut self, process: &mut Process) -> Result<Next> {
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let mut stream = tokio::select! {
                result = process.child.wait() => {
                    result?;
                    return Ok(Next::Crashed);
                }
                stream = process.listener.accept() => stream?.0,
                _ = tokio::time::sleep_until(deadline), if !process.ready => return Ok(Next::Crashed),
                _ = tokio::time::sleep_until(self.pending.map_or(deadline, |p| p.deadline)), if self.pending.is_some() => {
                    self.pending = None;
                    self.finish(Stage::Interrupted)?;
                    continue;
                }
            };
            if wire::check(&stream, process.pid).is_err() {
                continue;
            }
            let Ok(Ok(request)) = timeout(Duration::from_secs(1), wire::receive(&mut stream)).await
            else {
                continue;
            };
            let mut handoff = None;
            let reply = match request {
                Request::Hello if !process.ready => Reply::Boot {
                    maintenance: self.state.paused,
                },
                Request::Ready { port, peers } if !process.ready && port != 0 => {
                    self.deployment.port = port;
                    self.deployment.peers = peers;
                    process.ready = true;
                    self.finish(Stage::Completed)?;
                    Reply::Ok
                }
                Request::Inspect if process.ready => Reply::State(self.status(process).await),
                Request::Submit { id, intent, guard } if process.ready => self
                    .submit(process, id, intent, &guard)
                    .await
                    .unwrap_or(Reply::Failed),
                Request::Recorded { id } if process.ready => {
                    handoff = self
                        .pending
                        .filter(|p| p.id == id && p.deadline > Instant::now());
                    Reply::Ok
                }
                _ => Reply::Conflict,
            };
            let _ = timeout(Duration::from_secs(1), wire::send(&mut stream, reply)).await;
            if let Some(request) = handoff
                && let Some(next) = self.transition(request).await?
            {
                // Give the management response a chance to drain before
                // SIGTERM. Correctness depends on the durable journal, not
                // receipt delivery. A dropped response is queried by ID.
                sleep(Duration::from_millis(350)).await;
                return Ok(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_requests_do_not_replay_and_paused_state_survives() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("state.json");
        let deployment = Deployment {
            home: home.path().into(),
            web: None,
            peers: None,
            port: 7840,
            background: false,
        };
        let mut state = State {
            paused: true,
            ..Default::default()
        };
        let id = Uuid::new_v4();
        state.update(id, Intent::Start, Stage::Accepted);
        write_private(&path, &serde_json::to_vec(&state)?)?;
        let cold = Driver::open(deployment.clone(), path.clone())?;
        assert!(cold.pending.is_none());
        assert!(cold.state.paused);
        assert_eq!(cold.state.latest.unwrap().stage, Stage::Interrupted);
        let again = Driver::open(deployment, path)?;
        assert!(again.state.paused);
        assert_eq!(again.state.latest.unwrap().id, id);
        assert_eq!(again.state.revision, cold.state.revision);
        Ok(())
    }

    #[tokio::test]
    async fn manager_has_exclusive_ownership_of_a_single_home() -> Result<()> {
        let home = tempfile::tempdir()?;
        let owner = take_ownership(home.path(), false).await?;
        assert!(take_ownership(home.path(), false).await.is_err());
        drop(owner);
        take_ownership(home.path(), false).await?;
        Ok(())
    }
}
