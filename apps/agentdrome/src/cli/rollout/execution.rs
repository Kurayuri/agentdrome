//! Stopping and activation are separate, explicitly acknowledged steps.
use super::{
    home_identity,
    journal::{self, Action, Journal, Stage, Status},
    release::uid,
    service::{Unit, systemctl},
    unit::{self, Manager},
};
use crate::cli::recovery;
use anyhow::{Context, Result, ensure};
use std::{fs::File, os::unix::fs::MetadataExt, path::Path, time::Duration};

fn cold_lock(home: &Path) -> Result<File> {
    let path = home.join("host.lock");
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.uid() == uid()?,
        "unsafe host lock"
    );
    let file = File::open(&path)?;
    file.try_lock().context("the node is still in use")?;
    let held = file.metadata()?;
    let after = path.symlink_metadata()?;
    ensure!(
        held.dev() == meta.dev()
            && held.ino() == meta.ino()
            && held.dev() == after.dev()
            && held.ino() == after.ino(),
        "host lock changed"
    );
    Ok(file)
}

pub(super) fn check_cold(journal: &Journal, key: Option<&Path>) -> Result<File> {
    let home = &journal.plan.home;
    let guard = cold_lock(home)?;
    let Some(expected) = journal.cold_sha256.as_deref() else {
        // The original stop or checkpoint failed *before* switching the
        // unit. Only allow cancelling that attempt in the original home.
        ensure!(
            journal.latest().action == Action::Rollback
                && journal
                    .history
                    .iter()
                    .rev()
                    .nth(1)
                    .is_some_and(|r| r.action == Action::Switch
                        && r.stage == Stage::Stopping
                        && r.status == Status::Failed)
                && home_identity(home)? == journal.plan.home_identity,
            "missing cold checkpoint"
        );
        return Ok(guard);
    };
    if key.is_some()
        || home_identity(home)? != journal.plan.home_identity
        || recovery::cold_digest(home)? != expected
    {
        let key = key.context(
            "data changed; isolate it, restore the matching cold backup and use --key-file",
        )?;
        ensure!(
            recovery::restored_from(home, expected, key)?,
            "restored data does not match the rollout checkpoint"
        );
    }
    Ok(guard)
}

pub(super) async fn apply(
    journal: &mut Journal,
    unit: &Unit,
    manager: Manager,
    current: &str,
    lock: Option<File>,
) -> Result<()> {
    let action = journal.latest().action;
    let stage = journal.latest().stage;
    journal.save(unit, stage, Status::Running)?;
    let result = if stage == Stage::Stopping {
        stop(journal, unit, manager, action)
    } else {
        start(journal, unit, current, lock, action).await
    };
    if let Err(error) = result {
        // Publishing the final record can fail after the in-memory row
        // advanced. Retry the live check, never persist Healthy + Failed.
        let stage = match journal.latest().stage {
            Stage::Healthy => Stage::Starting,
            stage => stage,
        };
        journal.save(unit, stage, Status::Failed)?;
        return Err(error.context("rollout incomplete; check rollout status and service status"));
    }
    Ok(())
}

fn stop(journal: &mut Journal, unit: &Unit, manager: Manager, action: Action) -> Result<()> {
    if manager.enabled {
        systemctl(&["disable", &unit.name])?;
    }
    if manager.pid.is_some()
        && let Err(error) = systemctl(&["stop", &unit.name])
    {
        if manager.enabled && Manager::read(unit)?.pid == manager.pid {
            systemctl(&["enable", &unit.name])?;
        }
        return Err(error);
    }
    let stopped = Manager::read(unit)?;
    ensure!(
        !stopped.enabled && stopped.pid.is_none(),
        "user service did not stop"
    );
    let _lock = cold_lock(&journal.plan.home)?;
    let stage = match action {
        Action::Switch => {
            ensure!(
                home_identity(&journal.plan.home)? == journal.plan.home_identity,
                "home changed since preview"
            );
            journal.cold_sha256 = Some(recovery::cold_digest(&journal.plan.home)?);
            Stage::Stopped
        }
        Action::Rollback => Stage::Restoring,
    };
    journal.save(unit, stage, Status::Running)
}

async fn start(
    journal: &mut Journal,
    unit: &Unit,
    previous: &str,
    lock: Option<File>,
    action: Action,
) -> Result<()> {
    journal.save(unit, Stage::Starting, Status::Running)?;
    let plan = &journal.plan;
    let target = plan.target(action);
    let next = plan.body(unit, target)?;
    let starting = lock.is_some();
    if let Some(guard) = lock {
        // Only a verified release may be probed, and only on explicit apply.
        // Keep even its version check away from the user's home/environment.
        if let Some(expected) = &target.version {
            let version = tokio::process::Command::new(target.executable())
                .env_clear()
                .current_dir(&target.dir)
                .arg("--version")
                .kill_on_drop(true)
                .output();
            let out = tokio::time::timeout(Duration::from_secs(5), version).await??;
            ensure!(
                out.status.success()
                    && std::str::from_utf8(&out.stdout)?.trim() == format!("agentdrome {expected}"),
                "verified executable does not report the planned version"
            );
        }
        unit.reload(Some(previous), Some(&next))?;
        let manager = Manager::read(unit)?;
        ensure!(
            !manager.stale && manager.pid.is_none() && !manager.enabled,
            "unexpected service state after reload"
        );
        drop(guard);
    }
    let _activation = journal::lock_activation(unit)?;
    let activate = async {
        if starting {
            systemctl(&["start", &unit.name])?;
        }
        let checked = unit::healthy(unit, plan, target).await?;
        if plan.enabled {
            systemctl(&["enable", &unit.name])?;
        }
        let manager = Manager::read(unit)?;
        ensure!(
            manager.pid == checked.pid && !manager.stale && manager.enabled == plan.enabled,
            "service did not stay healthy"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = activate {
        if unit.existing()?.as_ref() == Some(&next) {
            // Attempt both, even if the manager temporarily rejects stop.
            let stop = systemctl(&["stop", &unit.name]);
            let disable = systemctl(&["disable", &unit.name]);
            stop.context("service may still be running; check service status")?;
            disable.context("automatic startup may still be enabled; check service status")?;
        }
        return Err(error);
    }
    let status = match action {
        Action::Switch => Status::Applied,
        Action::Rollback => Status::RolledBack,
    };
    journal.save(unit, Stage::Healthy, status)
}
