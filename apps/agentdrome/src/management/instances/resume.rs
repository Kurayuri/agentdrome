//! Explicit W11 branch creation, never used by an ordinary launch/restart.
//! The migration module validates the full restored bundle and its digest.
//! Here we also require the selected account, project and active rollout
//! to match the authorized W07 interactive instance at this target.
use super::{
    Catalog, Context, Outcome, Plan, changed, execute,
    integrations::{Extension, Purpose, preflight},
    workspace::Workspaces,
};
use crate::{host::App, management::contract::Actor};
use rustix::process::geteuid;
use serde_json::Value;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Fork<'a> {
    pub thread: Uuid,
    pub rollout: &'a Path,
    root: PathBuf,
    stamp: RolloutStamp,
}

pub(in crate::management) type RolloutStamp = (u64, u64, u64, i64, i64);

pub(in crate::management) fn rollout_stamp(path: &Path) -> Outcome<RolloutStamp> {
    let meta = path.symlink_metadata().map_err(|_| changed())?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.uid() != geteuid().as_raw()
        || path.canonicalize().as_deref().ok() != Some(path)
    {
        return Err(changed());
    }
    Ok((
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}

impl<'a> Fork<'a> {
    pub(super) fn capture(
        thread: Uuid,
        (rollout, stamp): (&'a Path, RolloutStamp),
        root: PathBuf,
    ) -> Outcome<Self> {
        let fork = Self {
            thread,
            rollout,
            root,
            stamp,
        };
        fork.verify()?;
        Ok(fork)
    }

    pub fn verify(&self) -> Outcome<()> {
        let components = self
            .rollout
            .strip_prefix(&self.root)
            .map_err(|_| changed())?
            .iter()
            .map(|c| c.to_str().ok_or_else(changed))
            .collect::<Outcome<Vec<_>>>()?;
        let [digest, "codex", "sessions", folders @ .., name] = components.as_slice() else {
            return Err(changed());
        };
        if self.thread.is_nil()
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || folders.len() > 3
            || !folders
                .iter()
                .all(|s| matches!(s.len(), 2 | 4) && s.bytes().all(|b| b.is_ascii_digit()))
            || !name.starts_with("rollout-")
            || !name.ends_with(&format!("-{}.jsonl", self.thread))
            || rollout_stamp(self.rollout)? != self.stamp
        {
            return Err(changed());
        }
        Ok(())
    }
}

pub(in crate::management) fn workspaces(app: &App, actor: &Actor) -> Outcome<Vec<String>> {
    Ok(Workspaces::for_owner(app.core.store().home(), &actor.owner)?.list())
}

pub(in crate::management) fn workspace(app: &App, actor: &Actor, name: &str) -> Outcome<PathBuf> {
    Workspaces::for_owner(app.core.store().home(), &actor.owner)?.existing(name)
}

pub(in crate::management) async fn resume_preview(
    ctx: &Context<'_>,
    id: Uuid,
    account_id: Uuid,
    project: &Path,
) -> Outcome<Plan> {
    let table = Catalog::load(ctx)?;
    let row = table.owned(&ctx.actor.owner, id)?;
    if row.settings.account_id != account_id || row.project.path != project {
        return Err(changed());
    }
    preflight(ctx, id, Purpose::Resume).await
}

pub(in crate::management) async fn resume_start(
    ctx: &Context<'_>,
    id: Uuid,
    account_id: Uuid,
    project: &Path,
    guard: Value,
    thread: Uuid,
    rollout: (&Path, RolloutStamp),
) -> Outcome<Value> {
    // Pin the restored file before account checks and client initialization.
    // The protocol verifies it again on either side of thread/fork.
    let fork = Fork::capture(
        thread,
        rollout,
        ctx.app
            .core
            .store()
            .home()
            .join("data/session-migration/restored"),
    )?;
    if resume_preview(ctx, id, account_id, project).await?.guard != guard {
        return Err(changed());
    }
    let table = Catalog::load(ctx)?;
    let row = table.owned(&ctx.actor.owner, id)?;
    fork.verify()?;
    execute(ctx, row, guard, Extension::Resume(fork), None).await
}
