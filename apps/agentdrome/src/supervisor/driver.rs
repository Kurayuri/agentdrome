//! Supervisor run loop. Exactly one child owns the home. Cold maintenance
//! starts once the child has exited and never executes plugins in the parent.
use super::{
    model::{Intent, Stage, State, Status, UnitState},
    process::{Deployment, Process, take_ownership},
    systemd, updates,
    wire::{self, Reply, Request},
};
use agentdrome_contracts::Role;
use agentdrome_core::{private_dir, write_private};
use agentdrome_platform::files::read_owned;
use anyhow::{Result, bail, ensure};
use std::{path::PathBuf, process::id, time::Duration};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

impl Deployment {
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
            driver.select_mode()?;
            let launch = if driver.state.paused {
                Ok(None)
            } else {
                driver.updates.program()
            };
            let mut process = match launch.and_then(|program| {
                driver
                    .deployment
                    .spawn(role.take(), name.take().as_deref(), program)
            }) {
                Ok(process) => process,
                Err(_) if driver.updates.revert()? => continue,
                Err(_) if !driver.state.paused && driver.updates.managed() => {
                    driver.pause()?;
                    continue;
                }
                Err(error) => return Err(error),
            };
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
                Next::Upgrade => {
                    if driver.updates.prepare().is_err() {
                        driver.updates.revert()?;
                    }
                }
                Next::Publish => {
                    if driver.updates.publish().is_err() {
                        driver.updates.revert()?;
                    }
                }
                Next::Crashed => {
                    if driver.updates.revert()? {
                        continue;
                    }
                    // An interrupted application is not permission to replay
                    // the previous operation. Keep a recovery path instead.
                    ensure!(
                        !driver.state.paused
                            && (was_ready
                                || driver.state.latest.is_some()
                                || driver.updates.managed()),
                        "supervised service failed to start"
                    );
                    driver.pause()?;
                }
            }
        }
        Ok(())
    }
}

enum Next {
    Exit,
    Replace,
    Upgrade,
    Publish,
    Crashed,
}

#[derive(Clone, Copy)]
struct Pending {
    id: Uuid,
    intent: Option<Intent>,
    unit: UnitState,
    deadline: Instant,
}

struct Driver {
    updates: updates::Engine,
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
            updates: updates::Engine::open(&deployment)?,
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

    fn select_mode(&mut self) -> Result<()> {
        if let Some(paused) = self.updates.rollback_paused() {
            self.state.paused = paused;
            // Trial/launch override the stopped mode in memory only. On
            // recovery also repair an earlier start left on disk.
            if paused {
                self.persist()?;
            }
        }
        Ok(())
    }

    fn complete_update(&mut self) -> Result<()> {
        if self.updates.rollback_paused() == Some(false) {
            // The real child is healthy and ready. Write the service mode
            // before committing the version. If interrupted between writes,
            // the pending journal restores maintenance at the next launch.
            self.state.unexpected_exit = None;
            self.persist()?;
        }
        self.updates.complete()
    }

    fn pause(&mut self) -> Result<()> {
        self.state.paused = true;
        self.state.unexpected_exit = Some(agentdrome_contracts::now());
        self.pending = None;
        self.finish(Stage::Failed)?;
        self.persist()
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
            version: process.health.as_ref().map_or_else(
                || env!("CARGO_PKG_VERSION").to_owned(),
                |health| health.version.clone(),
            ),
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
        if self.pending.is_some() || !status.available.contains(&intent) || status.guard()? != guard
        {
            return Ok(Reply::Conflict);
        }
        self.state.update(id, intent, Stage::Accepted);
        self.persist()?;
        if intent.transition() {
            self.pending = Some(Pending {
                id,
                intent: Some(intent),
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
        let Some(intent) = request.intent else {
            self.updates.begin(request.id)?;
            return Ok(Some(Next::Upgrade));
        };
        let next = match intent {
            Intent::Background => {
                if systemd::apply(&self.deployment, intent, request.unit)
                    .await
                    .is_err()
                {
                    self.finish(Stage::Failed)?;
                    return Ok(None);
                }
                Next::Exit
            }
            Intent::Stop | Intent::Start | Intent::Restart => {
                self.state.paused = intent == Intent::Stop;
                self.state.unexpected_exit = None;
                Next::Replace
            }
            _ => bail!("unexpected service transition"),
        };
        self.finish(Stage::Switching)?;
        Ok(Some(next))
    }

    fn update(&mut self, process: &Process, request: updates::Request) -> Reply {
        let health = match &request {
            updates::Request::Status(value)
            | updates::Request::Preview { health: value, .. }
            | updates::Request::Apply { health: value, .. } => value,
        };
        if health.maintenance != self.state.paused {
            return Reply::Conflict;
        }
        let applying = match &request {
            updates::Request::Apply { id, .. } if self.pending.is_none() => Some(*id),
            updates::Request::Apply { .. } => return Reply::Update(updates::Reply::Conflict),
            _ => None,
        };
        let response = self
            .updates
            .request(request, process.pid)
            .unwrap_or(updates::Reply::Invalid);
        if let Some(id) = applying
            && matches!(response, updates::Reply::Accepted)
        {
            self.pending = Some(Pending {
                id,
                intent: None,
                unit: UnitState::Unavailable,
                deadline: Instant::now() + Duration::from_secs(10),
            });
        }
        Reply::Update(response)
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
                    self.updates.interrupt()?;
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
            let mut readiness = None;
            let reply = match request {
                Request::Hello if !process.ready => Reply::Boot {
                    maintenance: self.state.paused,
                },
                Request::Health(health)
                    if !process.ready && !self.state.paused && self.updates.accepts(&health) =>
                {
                    process.health = Some(health);
                    if self.updates.trial() {
                        Reply::Trial
                    } else {
                        Reply::Ok
                    }
                }
                Request::Ready { port, peers }
                    if !process.ready
                        && port != 0
                        && (process.health.is_some() || self.state.paused)
                        && !self.updates.trial() =>
                {
                    readiness = Some((port, peers));
                    Reply::Ok
                }
                Request::Inspect if process.ready => Reply::State(self.status(process).await),
                Request::Update(request) if process.ready => self.update(process, request),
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
            let trial = matches!(reply, Reply::Trial);
            let sent = timeout(Duration::from_secs(1), wire::send(&mut stream, reply)).await;
            if (trial || readiness.is_some()) && !matches!(sent, Ok(Ok(()))) {
                return Ok(Next::Crashed);
            }
            if let Some((port, peers)) = readiness {
                if process.child.try_wait()?.is_some() {
                    return Ok(Next::Crashed);
                }
                self.complete_update()?;
                self.deployment.port = port;
                self.deployment.peers = peers;
                process.ready = true;
                self.finish(Stage::Completed)?;
            }
            if trial {
                return Ok(Next::Publish);
            }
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
