//! Keep the private plan outside the data tree being restored. Only a
//! bounded projection, without paths, arguments or diagnostics, goes in home.
use super::{
    Plan,
    release::{is_digest, trusted_dir, uid},
    service::Unit,
    unit::version,
};
use agentdrome_contracts::{now, valid_id};
use agentdrome_core::write_private;
use agentdrome_platform::files::{ensure_private_dir, read_owned};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LIMIT: usize = 64;

fn directory(unit: &Unit) -> PathBuf {
    unit.path.with_file_name(format!(".{}.rollout", unit.name))
}

pub(super) fn check_location(unit: &Unit) -> Result<()> {
    trusted_dir(&directory(unit))
}

// Only the confirmed start holds this particular journal inode locked.
// The lock disappears on power loss, unlike the Starting record, and a
// concurrent service stop/disable only holds the directory lock.
pub(super) fn lock_activation(unit: &Unit) -> Result<File> {
    let guard = File::open(directory(unit).join("current.json"))?;
    guard.try_lock()?;
    Ok(guard)
}

pub(super) fn activation_in_progress(unit: &Unit) -> Result<bool> {
    match File::open(directory(unit).join("current.json"))?.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

pub(super) fn lock(unit: &Unit) -> Result<File> {
    let parent = unit.path.parent().context("missing unit parent")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let dir = directory(unit);
    ensure_private_dir(&dir)?;
    File::open(parent)?.sync_all()?;
    let guard = File::open(dir)?;
    guard
        .try_lock()
        .context("another service operation is active")?;
    Ok(guard)
}

pub(super) fn private_file(path: &Path) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.uid() == uid()? && meta.mode() & 0o077 == 0,
        "expected a private regular file"
    );
    Ok(true)
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !private_file(path)? {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&read_owned(
        path,
        256 * 1024,
    )?)?))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Switch,
    Rollback,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Stopping,
    Stopped,
    Restoring,
    Starting,
    Healthy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Running,
    Applied,
    RolledBack,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub id: Uuid,
    pub node_id: String,
    pub batch: String,
    pub action: Action,
    from_version: Option<String>,
    to_version: Option<String>,
    release_sha256: String,
    pub status: Status,
    pub stage: Stage,
    started_at: i64,
    finished_at: Option<i64>,
}

fn validate(rows: &[Record]) -> Result<()> {
    ensure!(rows.len() <= LIMIT, "invalid rollout history");
    for row in rows {
        ensure!(
            valid_id(&row.node_id) && valid_id(&row.batch) && is_digest(&row.release_sha256),
            "invalid rollout metadata"
        );
        for v in [&row.from_version, &row.to_version].into_iter().flatten() {
            version(v)?;
        }
    }
    Ok(())
}

pub(super) fn history(home: &Path) -> Result<Vec<Record>> {
    let rows = read::<Vec<Record>>(&home.join("rollouts.json"))?.unwrap_or_default();
    validate(&rows)?;
    Ok(rows)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub plan: Plan,
    pub cold_sha256: Option<String>,
    pub history: Vec<Record>,
}

impl Journal {
    pub fn load(unit: &Unit) -> Result<Option<Self>> {
        let dir = directory(unit);
        let path = dir.join("current.json");
        // An ordinary CLI may have no usable systemd configuration. An
        // empty lock directory does not put this home into maintenance.
        if let Err(error) = path.symlink_metadata() {
            if error.kind() == ErrorKind::NotFound || !unit.path.is_file() {
                return Ok(None);
            }
            return Err(error.into());
        }
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.uid() == uid()? && meta.mode() & 0o077 == 0,
            "unsafe rollout directory"
        );
        trusted_dir(&dir)?;
        let journal = read::<Self>(&path)?.context("rollout journal disappeared")?;
        validate(&journal.history)?;
        let last = journal.history.last().context("empty rollout journal")?;
        ensure!(
            last.node_id == journal.plan.node_id
                && last.batch == journal.plan.batch
                && last.release_sha256 == journal.plan.target(last.action).sha256
                && journal.cold_sha256.as_deref().is_none_or(is_digest),
            "invalid rollout journal"
        );
        Ok(Some(journal))
    }

    pub fn latest(&self) -> &Record {
        self.history
            .last()
            .expect("journal always contains a current record")
    }

    pub fn begin(&mut self, action: Action) {
        if action == Action::Rollback
            && let Some(row) = self.history.last_mut()
            && row.status == Status::Running
        {
            row.status = Status::Failed;
            row.finished_at = Some(now());
        }
        let source = if action == Action::Rollback && self.cold_sha256.is_none() {
            &self.plan.old
        } else {
            self.plan.source(action)
        };
        let target = self.plan.target(action);
        self.history.push(Record {
            id: Uuid::new_v4(),
            node_id: self.plan.node_id.clone(),
            batch: self.plan.batch.clone(),
            action,
            from_version: source.version.clone(),
            to_version: target.version.clone(),
            release_sha256: target.sha256.clone(),
            status: Status::Running,
            stage: Stage::Stopping,
            started_at: now(),
            finished_at: None,
        });
        self.history
            .drain(..self.history.len().saturating_sub(LIMIT));
    }

    pub fn save(&mut self, unit: &Unit, stage: Stage, status: Status) -> Result<()> {
        let row = self.history.last_mut().context("missing rollout")?;
        row.stage = stage;
        row.status = status;
        row.finished_at = (status != Status::Running).then(now);
        let private = directory(unit).join("current.json");
        let public = self.plan.home.join("rollouts.json");
        private_file(&private)?;
        private_file(&public)?;
        write_private(&private, &serde_json::to_vec(self)?)?;
        write_private(&public, &serde_json::to_vec(&self.history)?)?;
        Ok(())
    }
}
