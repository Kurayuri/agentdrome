//! Appliance-side release journal. No ticket, key, input path, account data
//! or executable argument is stored in this file. Every start selects a
//! release by signed ID and digest. Only a live readiness message commits it.
#[cfg(test)]
mod tests;

use super::{
    archives::{Archives, backup_space, restore_space},
    catalog::{Build, Catalog, version},
    model::{Backup, Change, Health, Journal, Phase, Plan, Record, Reply, Report, Request},
};
use crate::{cli::rollout::release::sha256, supervisor::Deployment};
use agentdrome_contracts::now;
use agentdrome_core::write_private;
use agentdrome_platform::files::read_owned;
use anyhow::{Context, Result, ensure};
use std::{env, path::PathBuf};
use uuid::Uuid;

const HISTORY: usize = 16;

pub(crate) struct Program {
    pub source: PathBuf,
    pub trial: Option<PathBuf>,
}

pub(crate) struct Engine {
    home: PathBuf,
    web: Option<PathBuf>,
    journal: PathBuf,
    state: Journal,
    trial: Option<tempfile::TempDir>,
}

impl Engine {
    pub fn open(deployment: &Deployment) -> Result<Self> {
        let journal = deployment.home.join("supervisor/updates.json");
        let state: Journal = if journal.try_exists()? {
            serde_json::from_slice(&read_owned(&journal, 128 * 1024)?)?
        } else {
            Journal::default()
        };
        ensure!(state.history.len() <= HISTORY, "invalid release history");
        let mut result = Self {
            journal,
            state,
            home: deployment.home.clone(),
            web: deployment.web.clone(),
            trial: None,
        };
        // Never replay a possibly interrupted switch. The previous proven
        // release remains selected until a new child reports live readiness.
        match result.state.phase() {
            Some(Phase::Accepted) => result.mark(Phase::Interrupted)?,
            Some(Phase::Preparing | Phase::Probe | Phase::Starting) => {
                if let Some(entry) = result.state.history.front()
                    && entry.change.switch()
                    && let Ok(storage) = Archives::new(&result.home)
                {
                    // Failure to remove an interrupted trial is not a
                    // reason to prevent recovery of the live installation.
                    let _ = storage.discard_trial(entry.id);
                }
                result.mark(Phase::Reverting)?
            }
            _ => {}
        }
        Ok(result)
    }

    fn mark(&mut self, phase: Phase) -> Result<()> {
        self.state.update(phase);
        write_private(&self.journal, &serde_json::to_vec(&self.state)?)
    }

    pub fn pending(&self) -> bool {
        self.state.phase().is_some_and(Phase::pending)
    }

    pub fn managed(&self) -> bool {
        self.state.active.is_some()
    }

    /// Only the trial and candidate may run during a rollback requested
    /// from maintenance. A failed or interrupted rollback must restore the
    /// stopped service, even if a previous manager persisted a start first.
    pub fn rollback_paused(&self) -> Option<bool> {
        let row = self.state.history.front()?;
        if !row.maintenance || !matches!(row.change, Change::Rollback {}) {
            return None;
        }
        match row.phase {
            Phase::Probe | Phase::Starting => Some(false),
            Phase::Reverting => Some(true),
            _ => None,
        }
    }

    fn index(&self) -> Result<Catalog> {
        let index = Catalog::load()?;
        let base = index.base()?;
        ensure!(
            !self.home.starts_with(&index.root)
                && !index.root.starts_with(&self.home)
                && self
                    .web
                    .as_ref()
                    .is_none_or(|web| web == &index.root.join(&base.id).join("web"))
                && env::var_os("AGENTDROME_PLUGIN_DIR").is_none(),
            "only a complete managed release can change versions"
        );
        Ok(index)
    }

    fn required(&self, change: &Change) -> Result<u64> {
        match change {
            // Verification streams the existing archive without extracting it.
            Change::Verify { .. } => Ok(0),
            Change::Restore { archive } => restore_space(self.find_archive(*archive)?, 0),
            _ => backup_space(&self.home),
        }
    }

    fn report(
        &self,
        current: &Health,
        pid: u32,
        index: &Catalog,
        change: &Change,
    ) -> Result<Report> {
        let active = self.state.active.as_ref().unwrap_or(index.base()?);
        ensure!(index.get(&active.id)? == active, "active release missing");
        let free = Archives::new(&self.home)?.available()?;
        let required = self.required(change)?;
        Ok(Report {
            grant: None,
            installation: self.state.installation,
            maintenance: current.maintenance,
            node: current.node.clone(),
            pid,
            healthy: !current.maintenance
                && current.healthy
                && current.version == active.version
                && !self.pending(),
            current: active.clone(),
            previous: self.state.previous.clone(),
            history: self.state.history.clone(),
            key_id: index.key_id.clone(),
            releases: index.builds.clone(),
            free,
            required,
            revision: self.state.revision,
        })
    }

    fn find_archive(&self, id: Uuid) -> Result<&Backup> {
        self.state
            .history
            .iter()
            .filter_map(|row| row.backup.as_ref())
            .find(|b| b.id == id)
            .context("unknown archive")
    }

    fn plan(&self, change: Change, health: &Health, pid: u32) -> Result<Plan> {
        let index = self.index()?;
        let report = self.report(health, pid, &index, &change)?;
        let recovery =
            report.maintenance && !self.pending() && !matches!(change, Change::Switch { .. });
        ensure!(
            (report.healthy || recovery) && report.free >= report.required,
            "not ready or insufficient space"
        );
        let mut snapshot = None;
        let target = match &change {
            Change::Switch { release } => {
                let target = index.get(release)?;
                ensure!(
                    version(&target.version)? > version(&report.current.version)?,
                    "expected a newer version"
                );
                target.clone()
            }
            Change::Rollback {} => {
                let target = report.previous.context("no prior installation")?;
                ensure!(
                    version(&target.version)? < version(&report.current.version)?,
                    "rollback cannot install a newer release"
                );
                target
            }
            Change::Verify { archive } | Change::Restore { archive } => {
                let saved = self.find_archive(*archive)?;
                let source = self
                    .state
                    .history
                    .iter()
                    .find(|r| r.id == *archive)
                    .context("missing source release")?;
                snapshot = Some((source.from.clone(), saved.clone()));
                report.current.clone()
            }
            Change::Backup {} => report.current.clone(),
        };
        if !recovery {
            index.verify(&report.current)?;
        }
        if change.switch() {
            index.verify(&target)?;
        }
        let guard = sha256(serde_json::to_vec(&(
            &index.key_id,
            &index.revision,
            &change,
            &report.current,
            &target,
            &snapshot,
            report.revision,
            pid,
            health,
        ))?);
        Ok(Plan {
            maintenance: report.maintenance,
            snapshot,
            from: report.current,
            to: target,
            change,
            node: report.node,
            key_id: index.key_id,
            required: report.required,
            free: report.free,
            guard,
        })
    }

    pub fn request(&mut self, request: Request, pid: u32) -> Result<Reply> {
        match request {
            Request::Status(health) => Ok(Reply::Status(Box::new(self.report(
                &health,
                pid,
                &self.index()?,
                &Change::Backup {},
            )?))),
            Request::Preview { change, health } => {
                Ok(Reply::Plan(Box::new(self.plan(change, &health, pid)?)))
            }
            Request::Apply {
                id,
                change,
                health,
                guard,
            } => {
                let checked = self.plan(change, &health, pid)?;
                if checked.guard != guard {
                    return Ok(Reply::Conflict);
                }
                self.accept(id, checked, health)?;
                Ok(Reply::Accepted)
            }
        }
    }

    fn accept(&mut self, id: Uuid, checked: Plan, health: Health) -> Result<()> {
        let before = self.state.clone();
        if self.state.history.len() == HISTORY {
            // Keep the installation proof AND the archive the cold phase
            // must still find after this journal write and a possible restart.
            let selected = checked.snapshot.as_ref().map(|(_, backup)| backup.id);
            let installation = self.state.installation;
            let oldest = self
                .state
                .history
                .iter()
                .rposition(|entry| Some(entry.id) != installation && Some(entry.id) != selected)
                .context("invalid release history")?;
            self.state.history.remove(oldest);
        }
        self.state.active = Some(checked.from.clone());
        if !health.maintenance {
            self.state.required = health.enabled;
        }
        self.state.history.push_front(Record {
            maintenance: health.maintenance,
            id,
            node: checked.node,
            at: now(),
            change: checked.change,
            from: checked.from,
            to: checked.to,
            phase: Phase::Accepted,
            backup: None,
        });
        if let Err(error) = self.mark(Phase::Accepted) {
            self.state = before;
            return Err(error);
        }
        Ok(())
    }

    pub fn interrupt(&mut self) -> Result<()> {
        if self.state.phase() == Some(Phase::Accepted) {
            self.mark(Phase::Interrupted)?;
        }
        Ok(())
    }

    pub fn begin(&mut self, id: Uuid) -> Result<()> {
        ensure!(
            self.state
                .history
                .front()
                .is_some_and(|r| r.id == id && r.phase == Phase::Accepted),
            "approval belongs to another update"
        );
        self.mark(Phase::Preparing)
    }

    pub fn prepare(&mut self) -> Result<()> {
        let run = self.state.history.front().context("no update")?.clone();
        ensure!(run.phase == Phase::Preparing, "not a cold transition");
        let index = self.index()?;
        if !run.maintenance {
            index.verify(&run.from)?;
        }
        if run.change.switch() {
            index.verify(&run.to)?;
        }
        let storage = Archives::new(&self.home)?;
        ensure!(
            storage.available()? >= self.required(&run.change)?,
            "insufficient space for the approved operation"
        );
        match run.change {
            Change::Verify { archive } => {
                storage.verify(&self.home, self.find_archive(archive)?)?;
            }
            Change::Restore { archive } => {
                storage.restore(&self.home, self.find_archive(archive)?, run.id, &run.node)?
            }
            _ => {
                let saved = storage.backup(&self.home, run.id)?;
                self.state
                    .history
                    .front_mut()
                    .context("missing run")?
                    .backup = Some(saved.clone());
                self.mark(Phase::Preparing)?;
                if run.change.switch() {
                    self.trial = Some(storage.trial(&self.home, &saved, &run.node)?);
                    return self.mark(Phase::Probe);
                }
            }
        }
        self.mark(Phase::Starting)
    }

    fn selected(&self) -> Option<&Build> {
        if matches!(self.state.phase(), Some(Phase::Probe | Phase::Starting)) {
            self.state.history.front().map(|r| &r.to)
        } else {
            self.state.active.as_ref()
        }
    }

    pub fn program(&self) -> Result<Option<Program>> {
        let Some(build) = self.selected() else {
            return Ok(None);
        };
        let source = self.index()?.verify(build)?;
        let trial = if self.state.phase() == Some(Phase::Probe) {
            Some(
                self.trial
                    .as_ref()
                    .context("missing isolated copy")?
                    .path()
                    .join("home"),
            )
        } else {
            None
        };
        Ok(Some(Program { source, trial }))
    }

    pub fn accepts(&self, health: &Health) -> bool {
        let Some(build) = self.selected() else {
            return true;
        };
        self.state
            .history
            .front()
            .is_some_and(|row| row.node == health.node)
            && build.version == health.version
            && (!self.pending() || health.healthy && self.state.required.is_subset(&health.enabled))
    }

    pub fn trial(&self) -> bool {
        self.state.phase() == Some(Phase::Probe)
    }

    pub fn publish(&mut self) -> Result<()> {
        self.trial.take().context("missing trial")?.close()?;
        self.mark(Phase::Starting)
    }

    pub fn complete(&mut self) -> Result<()> {
        match self.state.phase() {
            Some(Phase::Starting) => {
                let entry = self
                    .state
                    .history
                    .front()
                    .context("missing update record")?;
                if entry.change.switch() {
                    self.state.installation =
                        matches!(entry.change, Change::Switch { .. }).then_some(entry.id);
                    // A rollback is terminal. Rolling forward must again
                    // pass the hub's pilot and live expansion gates.
                    self.state.previous = self.state.installation.map(|_| entry.from.clone());
                    self.state.active = Some(entry.to.clone());
                }
                self.mark(if entry.maintenance && !entry.change.switch() {
                    Phase::Completed
                } else {
                    Phase::Healthy
                })?;
            }
            Some(Phase::Reverting) => self.mark(Phase::Recovered)?,
            _ => {}
        }
        Ok(())
    }

    pub fn revert(&mut self) -> Result<bool> {
        self.trial.take();
        match self.state.phase() {
            Some(Phase::Preparing | Phase::Probe | Phase::Starting) => {
                self.mark(Phase::Reverting)?;
                return Ok(true);
            }
            Some(Phase::Reverting) => self.mark(Phase::Failed)?,
            Some(Phase::Accepted) => self.mark(Phase::Interrupted)?,
            _ => {}
        }
        Ok(false)
    }
}
