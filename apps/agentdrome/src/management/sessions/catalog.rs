//! The native plugin owns the bytes and branch graph. This small per-owner
//! index holds approved digests and workspace selections, never a transcript,
//! title, source path or access token. Confirmations share the mutation gate.
use super::{Context, Outcome, authority, changed, denied, instances, invalid, storage};
use agentdrome_platform::launch::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

pub(super) fn hash(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub(super) fn digest(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Mapping {
    pub backup_id: String,
    pub workspace: String,
    pub copy: u16,
    pub restored: bool,
    stamp: String,
}

fn directory(ctx: &Context<'_>, workspace: &str) -> Outcome<(PathBuf, String)> {
    let path = instances::workspace(ctx.app, ctx.actor, workspace)?;
    let project = Project::inspect(path.clone()).map_err(|_| changed())?;
    Ok((path, hash(serde_json::to_vec(&project).map_err(storage)?)))
}

impl Mapping {
    pub fn new(
        ctx: &Context<'_>,
        backup_id: String,
        workspace: String,
        copy: u16,
    ) -> Outcome<Self> {
        let (_, stamp) = directory(ctx, &workspace)?;
        Ok(Self {
            backup_id,
            workspace,
            copy,
            stamp,
            restored: false,
        })
    }

    pub fn project(&self, ctx: &Context<'_>) -> Outcome<PathBuf> {
        let (path, stamp) = directory(ctx, &self.workspace)?;
        if stamp != self.stamp {
            return Err(changed());
        }
        Ok(path)
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Catalog {
    pub revision: u64,
    backups: Vec<String>,
    pub mappings: BTreeMap<String, Mapping>,
}

fn key(ctx: &Context<'_>) -> Outcome<String> {
    let destination = authority::current(ctx.app, ctx.actor)?.and_then(|grant| grant.destination);
    let key = serde_json::to_vec(&(&ctx.actor.owner, destination)).map_err(storage)?;
    Ok(format!("management.sessions.v1.{}", hash(key)))
}

impl Catalog {
    pub fn load(ctx: &Context<'_>) -> Outcome<Self> {
        Ok(ctx
            .app
            .core
            .store()
            .get(&key(ctx)?)
            .map_err(storage)?
            .unwrap_or_default())
    }

    pub fn backup(&self, id: &str) -> Outcome<()> {
        if digest(id) && self.backups.iter().any(|item| item == id) {
            Ok(())
        } else {
            Err(denied())
        }
    }

    pub fn mapping(&self, id: &str) -> Outcome<&Mapping> {
        if !digest(id) {
            return Err(invalid());
        }
        let plan = self.mappings.get(id).ok_or_else(denied)?;
        self.backup(&plan.backup_id)?;
        Ok(plan)
    }

    pub fn remember(&mut self, ctx: &Context<'_>, id: &str) -> Outcome<()> {
        if !digest(id) {
            return Err(invalid());
        }
        if self.backups.iter().any(|item| item == id) {
            return Ok(());
        }
        self.backups.push(id.to_owned());
        self.save(ctx)
    }

    pub fn save(&mut self, ctx: &Context<'_>) -> Outcome<()> {
        self.revision = self.revision.checked_add(1).ok_or_else(changed)?;
        ctx.check()?;
        ctx.app.core.store().set(&key(ctx)?, self).map_err(storage)
    }

    pub fn view(&self) -> Value {
        let mappings: Vec<_> = self.mappings.iter().map(|(id,m)| json!({
            "restore_id":id,"backup_id":m.backup_id,"workspace":m.workspace,"copy":m.copy,"restored":m.restored,
        })).collect();
        json!({"revision":self.revision,"backups":self.backups,"mappings":mappings})
    }
}
