//! Validate installations and recover the exact next step. Read-only, even
//! on the apply path: confirmation and live node authentication come later.
use super::{
    Confirm, Plan, Rollout, home_identity,
    journal::{self, Action, Journal, Stage},
    release::{Release, sha256},
    service::Unit,
    unit::{self, Manager},
};
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(super) struct Prepared {
    pub journal: Journal,
    pub action: Action,
    pub stage: Stage,
    pub state_hash: String,
}

impl Rollout {
    pub(super) fn prepare(
        &self,
        home: &Path,
        unit: &Unit,
        manager: Manager,
        confirm: &Confirm,
    ) -> Result<Prepared> {
        let previous = Journal::load(unit)?;
        let state_hash = sha256(serde_json::to_vec(&previous)?);
        let public = journal::history(home)?;
        let (journal, action, stage) = match self {
            Self::Switch {
                release,
                sha256: expected,
                version,
                ..
            } => {
                ensure!(
                    previous
                        .as_ref()
                        .is_none_or(|v| v.latest().stage == Stage::Healthy),
                    "finish the pending rollout first"
                );
                let live = unit::process(unit, home, manager)?;
                let plan = Plan {
                    home: home.to_owned(),
                    home_identity: home_identity(home)?,
                    node_id: confirm.node_id.clone(),
                    batch: confirm.batch.clone(),
                    options: live.options,
                    enabled: manager.enabled,
                    enabled_builtins: None,
                    old: Release {
                        sha256: sha256(Release::manifest(&live.dir)?),
                        dir: live.dir,
                        version: live.version,
                    },
                    new: Release {
                        dir: std::path::absolute(release)?,
                        version: Some(version.clone()),
                        sha256: expected.clone(),
                    },
                };
                plan.check(home, confirm)?;
                plan.old.verify()?;
                plan.new.verify()?;
                let history = previous.map_or(public, |v| v.history);
                (
                    Journal {
                        plan,
                        cold_sha256: None,
                        history,
                    },
                    Action::Switch,
                    Stage::Stopping,
                )
            }
            Self::Rollback {
                sha256: expected, ..
            } => {
                let j = previous.context("no recorded upgrade to roll back")?;
                ensure!(
                    j.latest().action == Action::Switch
                        && (j.cold_sha256.is_some() || j.latest().stage == Stage::Stopping)
                        && j.plan.old.sha256 == *expected,
                    "check the original release digest or complete the stop step first"
                );
                j.plan.check(home, confirm)?;
                j.plan.old.verify()?;
                (j, Action::Rollback, Stage::Stopping)
            }
            Self::Resume { .. } => {
                let j = previous.context("no rollout to resume")?;
                j.plan.check(home, confirm)?;
                let row = j.latest();
                let (action, stage) = (row.action, row.stage);
                ensure!(stage != Stage::Healthy, "this rollout has already finished");
                j.plan.target(action).verify()?;
                (j, action, stage)
            }
            Self::Status => unreachable!(),
        };
        if !matches!(self, Self::Switch { .. }) {
            journal.plan.source_builtins()?;
        }
        Ok(Prepared {
            journal,
            action,
            stage,
            state_hash,
        })
    }
}
