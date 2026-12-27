//! Persist the predicted native receipt *before* starting the write. If the
//! response is lost, recovery compares that exact receipt without replay.
use super::{
    catalog::{Catalog, State},
    model::{Check, Item, Owner, hash},
    store::{MAX_CHANGES, Store},
};
use agentdrome_plugin_sdk::Context;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Applying,
    Applied,
    RollingBack,
    RolledBack,
    Superseded,
    Reviewed,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub receipt: Uuid,
    pub at: i64,
    pub workspace: Option<PathBuf>,
    pub owner: Owner,
    pub definition: String,
    pub item: Item,
    pub before: State,
    pub after: State,
    pub status: Status,
}

impl Change {
    pub fn valid(&self) -> bool {
        self.item.valid()
            && !self.item.kind.native()
            && self.owner.valid()
            && hash(&self.definition)
            && !self.receipt.is_nil()
            && self.workspace.as_ref().is_none_or(|p| p.is_absolute())
            && self.before.valid(self.item.kind)
            && self.after.valid(self.item.kind)
            && self.after.receipt.is_some()
            && self.after.receipt != self.before.receipt
            && self.after.enabled == self.item.enabled
    }

    pub fn uncertain(&self) -> bool {
        matches!(self.status, Status::Applying | Status::RollingBack)
    }

    pub fn observed(&self, ctx: &mut Context, app: &str) -> Check<State> {
        let row = Catalog::default().pinned(ctx, app, &self.item)?;
        if row.owner != self.owner {
            return Err("owner_changed");
        }
        if row.digest != self.definition {
            return Err("digest_mismatch");
        }
        Ok(row.current)
    }

    pub fn public(&self) -> Value {
        json!({"receipt":self.receipt,"at":self.at,"workspace":self.workspace,"item":self.item,
            "scope":self.item.kind.scope(),"owner":self.owner,"status":self.status,
            "before":self.before.without_receipt(),"after":self.after.without_receipt(),
            "requires_review":self.uncertain()})
    }
}

impl Store {
    pub fn reserve(&mut self, ctx: &Context, change: Change) -> Result<usize> {
        if self.history.len() >= MAX_CHANGES {
            let done = self
                .history
                .iter()
                .position(|r| !r.uncertain() && r.status != Status::Applied)
                .or_else(|| self.history.iter().position(|r| !r.uncertain()));
            let Some(index) = done else {
                anyhow::bail!("请先复核已有的未知操作")
            };
            self.history.remove(index);
        }
        self.history.push(change);
        self.persist(ctx)?;
        Ok(self.history.len() - 1)
    }

    pub fn finish(&mut self, ctx: &Context, index: usize, status: Status) -> Result<Value> {
        ensure!(
            self.history[index].uncertain(),
            "操作记录已变化，请重新核对"
        );
        if matches!(status, Status::Applied | Status::RolledBack) {
            let (previous, tail) = self.history.split_at_mut(index);
            for row in previous {
                if row.status == Status::Applied && row.item.slot() == tail[0].item.slot() {
                    row.status = Status::Superseded;
                }
            }
        }
        self.history[index].status = status;
        self.persist(ctx)?;
        Ok(self.history[index].public())
    }
}
