//! Offline, single-node rollout. Stop before backing up, never open an
//! unknown home, and never hand migrated state directly to an old host.
mod execution;
mod journal;
mod prepare;
pub(crate) mod release;
mod unit;

use super::service::{self, Unit};
use agentdrome_contracts::valid_id;
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use journal::{Action, Journal, Stage, Status};
use prepare::Prepared;
use release::{Release, sha256, trusted_dir, uid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use unit::{Manager, Options};

#[derive(Subcommand)]
pub(super) enum Rollout {
    /// Show local, sanitized rollout history without starting the host
    Status,
    /// Verify both installations and stop this node for a cold backup
    Switch {
        #[command(flatten)]
        confirm: Confirm,
        /// Already unpacked, separately trusted Linux distribution
        #[arg(long)]
        release: PathBuf,
        /// Independently authenticated SHA-256 of the new SHA256SUMS file
        #[arg(long)]
        sha256: String,
        /// Required host version after switching
        #[arg(long)]
        version: String,
    },
    /// Continue the recorded step after backup, recovery or interruption
    Resume {
        #[command(flatten)]
        confirm: Confirm,
        /// External recovery key for a restored, session-cleared home
        #[arg(long)]
        key_file: Option<PathBuf>,
    },
    /// Stop for rollback. Isolate newer writes and restore the old backup before resume
    Rollback {
        #[command(flatten)]
        confirm: Confirm,
        /// Independently authenticated SHA-256 of the original SHA256SUMS file
        #[arg(long)]
        sha256: String,
    },
}

#[derive(Args)]
pub(super) struct Confirm {
    /// ID of this local node, never a remote target
    #[arg(long)]
    node_id: String,
    /// Public wave identifier, shared across nodes updated in this batch
    #[arg(long)]
    batch: String,
    /// SHA-256 of this exact step's preview
    #[arg(long, requires = "apply")]
    expect: Option<String>,
    #[arg(long, requires = "expect")]
    apply: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    home: PathBuf,
    home_identity: [u64; 6],
    node_id: String,
    batch: String,
    options: Options,
    enabled: bool,
    // Only captured after authenticating the source on confirmed switch.
    // Absence in an older journal is not evidence that nothing was enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled_builtins: Option<BTreeSet<String>>,
    old: Release,
    new: Release,
}

impl Plan {
    fn source_builtins(&self) -> Result<&BTreeSet<String>> {
        self.enabled_builtins.as_ref().context(
            "legacy rollout has no enabled plugin inventory; keep the node isolated and use manual recovery",
        )
    }

    fn source(&self, action: Action) -> &Release {
        match action {
            Action::Switch => &self.old,
            Action::Rollback => &self.new,
        }
    }

    fn target(&self, action: Action) -> &Release {
        match action {
            Action::Switch => &self.new,
            Action::Rollback => &self.old,
        }
    }

    fn check(&self, home: &Path, confirm: &Confirm) -> Result<()> {
        ensure!(
            self.home == home && self.node_id == confirm.node_id && self.batch == confirm.batch,
            "wrong home, local node ID or batch"
        );
        let next = unit::version(
            self.new
                .version
                .as_deref()
                .context("expected target version")?,
        )?;
        if let Some(previous) = &self.old.version {
            let current = unit::version(previous)?;
            let target = self.new.version.as_deref().unwrap_or_default();
            ensure!(
                next > current || next == current && (!target.contains('-') || target == previous),
                "use rollout rollback for a downgrade"
            );
        }
        for (a, b) in [
            (&self.old.dir, &self.new.dir),
            (&self.old.dir, &self.home),
            (&self.new.dir, &self.home),
        ] {
            ensure!(
                !a.starts_with(b) && !b.starts_with(a),
                "keep the two releases and home separate"
            );
        }
        Ok(())
    }

    fn body(&self, unit: &Unit, release: &Release) -> Result<String> {
        self.options.render(unit, &self.home, &release.dir)
    }
}

fn journal_home(home: &Path) -> PathBuf {
    if let Ok(dir) = home.canonicalize() {
        return dir;
    }
    // Between sealing and restoring a home the last component is absent.
    // Still resolve a symlinked parent and remove any trailing separator.
    if let (Some(parent), Some(name)) = (home.parent(), home.file_name())
        && let Ok(dir) = parent.canonicalize()
    {
        return dir.join(name);
    }
    home.components().collect()
}

// Without this check even `capabilities` would start a transient host and
// mutate stopped data. A service start is allowed only for the exact target
// of a confirmed activation. Other homes never share this journal.
pub(super) fn guard_cli(home: &Path, serving: bool) -> Result<()> {
    let canonical = journal_home(home);
    let home = canonical.as_path();
    let Ok(unit) = Unit::for_home(home) else {
        return Ok(());
    };
    let Some(journal) = Journal::load(&unit)? else {
        return Ok(());
    };
    let row = journal.latest();
    if row.stage != Stage::Healthy && journal.plan.home == home {
        let target = journal.plan.target(row.action);
        ensure!(
            serving
                && row.stage == Stage::Starting
                && row.status == Status::Running
                && std::env::current_exe()? == target.executable()
                && journal::activation_in_progress(&unit)?
                && journal
                    .plan
                    .options
                    .matches_current_process(home, &target.dir)?
                && unit.existing()?.as_ref() == Some(&journal.plan.body(&unit, target)?),
            "node maintenance in progress; inspect rollout status or service status"
        );
    }
    Ok(())
}

pub(super) fn service_guard(unit: &Unit, home: &Path, verb: &str) -> Result<File> {
    let guard = journal::lock(unit)?;
    // Stopping and disabling are independent recovery operations. A crash
    // after enable but before Healthy may leave a stopped unit enabled.
    if !matches!(verb, "stop" | "disable") {
        if let Some(journal) = Journal::load(unit)? {
            ensure!(
                journal.latest().stage == Stage::Healthy,
                "pending rollout; inspect rollout status first"
            );
        }
        // Unit names historically hash the spelling of --home. An alias
        // must not install or start a second unit against a stopped home.
        let canonical = journal_home(home);
        if canonical.as_os_str() != home.as_os_str() {
            guard_cli(&canonical, false)?;
        }
    }
    Ok(guard)
}

fn home_identity(home: &Path) -> Result<[u64; 6]> {
    let meta = home.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == uid()? && meta.mode() & 0o077 == 0,
        "expected a private home"
    );
    let lock = home.join("host.lock").symlink_metadata()?;
    let db = home.join("host.sqlite3").symlink_metadata()?;
    for file in [&lock, &db] {
        ensure!(
            file.is_file() && file.nlink() == 1 && file.uid() == meta.uid(),
            "expected the local host lock and database"
        );
    }
    Ok([
        meta.dev(),
        meta.ino(),
        lock.dev(),
        lock.ino(),
        db.dev(),
        db.ino(),
    ])
}

impl Rollout {
    pub async fn run(self, home: &Path) -> Result<Value> {
        let unit = Unit::for_home(home)?;
        let confirm = match &self {
            Self::Status => {
                let history = match Journal::load(&unit)? {
                    Some(journal) => journal.history,
                    None => {
                        trusted_dir(home)?;
                        home_identity(home)?;
                        journal::history(home)?
                    }
                };
                return Ok(json!({"status":"ok","history":history}));
            }
            Self::Switch { confirm, .. }
            | Self::Rollback { confirm, .. }
            | Self::Resume { confirm, .. } => confirm,
        };
        trusted_dir(home)?;
        if matches!(self, Self::Switch { .. }) {
            // Path equality discards a trailing slash, but the systemd unit
            // name and journal location are based on the original bytes.
            ensure!(
                home.canonicalize()?.as_os_str() == home.as_os_str(),
                "use the canonical service home without a trailing slash for rollout"
            );
        }
        let identity = home_identity(home)?;
        ensure!(
            uuid::Uuid::parse_str(&confirm.node_id).is_ok() && valid_id(&confirm.batch),
            "invalid node ID or batch"
        );
        let current = unit
            .existing()?
            .context("install a managed user service first")?;
        let manager = Manager::read(&unit)?;
        let Prepared {
            mut journal,
            action,
            stage,
            state_hash,
        } = self.prepare(home, &unit, manager, confirm)?;
        let plan = &journal.plan;
        let target = plan.target(action);
        ensure!(
            current == plan.body(&unit, &plan.old)? || current == plan.body(&unit, &plan.new)?,
            "unit changed since preview"
        );
        let original = action == Action::Rollback && journal.cold_sha256.is_none();
        if original {
            ensure!(
                identity == plan.home_identity && current == plan.body(&unit, &plan.old)?,
                "cannot cancel after the home or unit changed"
            );
        }
        let source = if original {
            &plan.old
        } else {
            plan.source(action)
        };
        let mut lock = None;
        if manager.pid.is_some() {
            let live = unit::process(&unit, home, manager)?;
            let required = match stage {
                Stage::Stopping => source,
                Stage::Starting => target,
                _ => anyhow::bail!("unexpected active service; inspect service status"),
            };
            ensure!(
                live.dir == required.dir && live.options == plan.options,
                "the active service changed"
            );
        } else if stage != Stage::Stopping {
            let Self::Resume { key_file, .. } = &self else {
                unreachable!()
            };
            ensure!(
                !manager.enabled,
                "automatic startup is still enabled; preview service disable, then use service disable --apply and retry rollout resume"
            );
            lock = Some(execution::check_cold(&journal, key_file.as_deref())?);
        }

        let step = if stage == Stage::Stopping {
            "stop"
        } else {
            "start"
        };
        let digest = sha256(serde_json::to_vec(&json!({
            "plan":plan, "action":action, "stage":stage,
            "step":step, "unit":sha256(&current), "manager":manager,
            "checkpoint":journal.cold_sha256, "home_identity":identity, "state":state_hash
        }))?);
        if !confirm.apply {
            return Ok(json!({"status":"preview","result":{
                "node_id":plan.node_id,"batch":plan.batch,"action":action,"step":step,
                "from_version":source.version,"to_version":target.version,
                "release_sha256":target.sha256,"plan_sha256":digest,"service":unit.name,
                "restore_startup":plan.enabled,"check_live_identity_on_apply":manager.pid.is_some()
            }}));
        }
        ensure!(
            confirm.expect.as_ref() == Some(&digest),
            "rollout plan changed; preview again"
        );
        if manager.pid.is_some() {
            let actual = unit::inspect(&unit, home, &plan.node_id, manager).await?;
            if matches!(self, Self::Switch { .. }) {
                if actual.version.is_none() {
                    let target = plan
                        .new
                        .version
                        .as_deref()
                        .context("expected target version")?;
                    ensure!(
                        unit::version(target)? >= unit::version(env!("CARGO_PKG_VERSION"))?,
                        "source version unknown; use a release at least as new as the rollout CLI"
                    );
                }
                journal.plan.enabled_builtins = Some(actual.enabled);
                journal.plan.old.version = actual.version;
                journal.plan.check(home, confirm)?;
            } else {
                let expected = if stage == Stage::Stopping {
                    source
                } else {
                    target
                };
                ensure!(
                    actual.version == expected.version,
                    "running host version has changed"
                );
                if action == Action::Switch && stage == Stage::Stopping {
                    ensure!(
                        &actual.enabled == plan.source_builtins()?,
                        "enabled bundled plugins changed since the confirmed switch"
                    );
                }
            }
        }
        // Preview cannot ask the running host for its version or plugin set.
        // Check the original package as a rollback target now that both are
        // known. On resume/rollback retain the original inventory, never the
        // possibly larger set enabled during an intervening upgrade.
        let required = journal.plan.source_builtins()?;
        if matches!(self, Self::Switch { .. }) {
            journal.plan.old.verify_enabled(required)?;
        }
        journal.plan.target(action).verify_enabled(required)?;
        // Authentication and the user's explicit approval must precede even
        // creating the private journal. Check again after serializing writers.
        let _guard = journal::lock(&unit)?;
        journal::check_location(&unit)?;
        ensure!(
            state_hash == sha256(serde_json::to_vec(&Journal::load(&unit)?)?)
                && home_identity(home)? == identity
                && unit.existing()?.as_ref() == Some(&current)
                && Manager::read(&unit)? == manager,
            "rollout or service changed; preview again"
        );
        if !matches!(self, Self::Resume { .. }) {
            journal.begin(action);
        }
        execution::apply(&mut journal, &unit, manager, &current, lock).await?;
        let next = match journal.latest().stage {
            Stage::Stopped => {
                "Back up this stopped home with recovery backup, then preview rollout resume."
            }
            Stage::Restoring => {
                "Isolate newer writes and restore the matching backup before rollout resume."
            }
            _ => "Check local plugins and pending deliveries before updating the next node.",
        };
        Ok(json!({"status":"ok","result":journal.latest(),"next":next}))
    }
}
