//! Journal a *single* file operation before mutating client content. Recovery
//! compares the destination and the displaced file, never repeats a write,
//! and never needs to put the user's AGENTS.md in our catalog.
use super::{
    Root,
    layout::{self, LIMIT, View},
};
use crate::{
    catalog::{App, Catalog, Item, Kind, Slot},
    files::{Dir, Stamp, digest, fingerprint, sha},
};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const CHANGED: &str = "目标文件或目录在确认期间发生变化，已停止写入";
const INCOMPLETE: &str = "发布未完成。请检查 resources.list，再用 resources.recover 核对实际文件";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub id: String,
    pub app: App,
    pub next: Option<Slot>,
    root: String,
    chain: Vec<String>,
    before: Option<Stamp>,
    after: Option<String>,
    staged: Option<Stamp>,
    nonce: Uuid,
    made_dir: bool,
    remove_dir: bool,
}

impl Pending {
    pub fn validate(&self, item: &Item) -> Result<()> {
        let slot = item.apps.get(&self.app);
        let old = item.active(self.app);
        let new = self.next.as_ref().and_then(|slot| slot.active.as_ref());
        let undo = self.next.as_ref().and_then(|slot| slot.undo.as_ref());
        // A forward operation may only publish the selected catalog revision
        // or turn it off. A rollback must consume the prior undo record.
        let coherent = if let Some(undo) = undo {
            undo.previous.as_ref() == old && new.is_none_or(|copy| copy.record == item.current)
        } else {
            slot.and_then(|slot| slot.undo.as_ref())
                .is_some_and(|undo| {
                    undo.previous.as_ref().map(|p| &p.record) == new.map(|p| &p.record)
                })
        };
        ensure!(
            coherent
                && slot.is_none_or(|s| s.root == self.root)
                && old.map(|copy| &copy.record) != new.map(|copy| &copy.record)
                && new.is_none_or(|copy| copy.owner == self.root && self.after.is_some())
                && old.is_none_or(|copy| self.before.is_some()
                    && (self.after.is_some() || copy.created || item.kind == Kind::Skill))
                && (!self.made_dir || (old.is_none() && self.before.is_none() && new.is_some()))
                && self.remove_dir
                    == (item.kind == Kind::Skill
                        && new.is_none()
                        && old.is_some_and(|copy| copy.created)),
            "发布记录与已登记的修订不一致"
        );
        if item.kind == Kind::Skill {
            ensure!(
                old.map(|copy| &copy.record.sha256) == self.before.as_ref().map(|s| &s.sha256)
                    && new.map(|copy| &copy.record.sha256) == self.after.as_ref(),
                "技能摘要与发布版本不对应"
            );
        }
        if let Some(old) = old {
            ensure!(
                old.owner == layout::owner(item.kind, &self.chain, self.before.as_ref())?,
                "原生文件归属记录不一致"
            );
        }
        ensure!(
            digest(&self.root)
                && self.nonce.get_version_num() == 4
                && self.chain.len()
                    == 1 + usize::from(self.app == App::Agy)
                        + 2 * usize::from(item.kind == Kind::Skill)
                && self.chain.iter().all(|s| digest(s))
                && self.next.as_ref().is_none_or(|slot| slot.root == self.root)
                && self.before.as_ref().is_none_or(|s| digest(&s.identity)
                    && digest(&s.sha256)
                    && s.mode & !0o644 == 0
                    && s.mode & 0o600 == 0o600)
                && self.after.as_deref().is_none_or(digest)
                && self.staged.as_ref().is_none_or(|s| digest(&s.identity)
                    && self
                        .before
                        .as_ref()
                        .is_none_or(|b| b.identity != s.identity)
                    && Some(&s.sha256) == self.after.as_ref()
                    && s.mode == self.mode())
                && self.before.as_ref().map(|s| &s.sha256) != self.after.as_ref(),
            "无效的未完成发布记录"
        );
        Ok(())
    }

    pub fn reserve(&self) -> usize {
        // A serialized Stamp contains two 64-hex digests and a mode.
        if self.after.is_some() && self.staged.is_none() {
            256
        } else {
            0
        }
    }

    fn temp(&self) -> String {
        format!(".agentdrome-{}.tmp", self.nonce)
    }

    pub fn summary(&self) -> Value {
        json!({"app":self.app,"id":self.id,"temporary":self.temp(),"before_sha256":self.before.as_ref().map(|s|&s.sha256),"after_sha256":self.after})
    }

    fn mode(&self) -> u32 {
        self.before.as_ref().map_or(0o600, |s| s.mode)
    }

    fn matches_after(&self, file: Option<&Stamp>) -> bool {
        file == self.staged.as_ref() && file.map(|s| &s.sha256) == self.after.as_ref()
    }

    fn inspect(&self, root: &Root, kind: Kind) -> Result<Resolution> {
        ensure!(root.key == self.root && root.app == self.app, CHANGED);
        let view = root.read(kind, &self.id)?;
        ensure!(view.chain == self.chain, CHANGED);
        let dir = view.dir.as_ref().context(CHANGED)?;
        if kind == Kind::Skill {
            ensure!(
                dir.contains_only(&[kind.target_file(), &self.temp()])?,
                CHANGED
            );
        }
        let temporary = dir.stamp(&self.temp(), LIMIT)?;
        let finished = if view.stamp() == self.before.as_ref() {
            ensure!(
                temporary.is_none() || self.matches_after(temporary.as_ref()),
                CHANGED
            );
            false
        } else {
            ensure!(
                self.matches_after(view.stamp())
                    && (temporary.is_none() || temporary == self.before),
                CHANGED
            );
            true
        };
        Ok(Resolution {
            view,
            temporary,
            finished,
        })
    }

    // Bind the new inode durably before rename. A different file with
    // identical bytes after a crash is still not ours to adopt or remove.
    fn stage(&mut self, catalog: &mut Catalog, dir: &Dir, output: Option<&str>) -> Result<()> {
        if let Some(text) = output {
            self.staged = Some(dir.create(&self.temp(), text, self.mode())?);
            let mut state = catalog.state.clone();
            state.pending = Some(self.clone());
            catalog.persist(state)?;
        }
        Ok(())
    }

    fn write(&self, dir: &Dir, kind: Kind) -> Result<()> {
        let file = kind.target_file();
        let temp = self.temp();
        let staged = dir.stamp(&temp, LIMIT)?;
        ensure!(
            self.matches_after(staged.as_ref()) && dir.stamp(file, LIMIT)? == self.before,
            CHANGED
        );
        if kind == Kind::Skill {
            ensure!(dir.contains_only(&[file, &temp])?, CHANGED);
        }
        match (&self.before, &staged) {
            (None, Some(_)) => dir.move_new(&temp, file)?,
            (Some(_), Some(_)) => dir.exchange(&temp, file)?,
            (Some(_), None) => dir.move_new(file, &temp)?,
            _ => bail!(CHANGED),
        }
        // A user may save between the precondition and rename. Restore the
        // displaced file when our output is still in place. Never unlink it.
        if self.before.is_some()
            && !matches!(dir.stamp(&temp,LIMIT), Ok(ref actual) if actual == &self.before)
        {
            if dir.stamp(file, LIMIT)? == staged {
                if staged.is_some() {
                    dir.exchange(&temp, file)?
                } else {
                    dir.move_new(&temp, file)?
                }
            }
            bail!(CHANGED);
        }
        ensure!(dir.stamp(file, LIMIT)? == staged, CHANGED);
        Ok(())
    }
}

struct Resolution {
    view: View,
    temporary: Option<Stamp>,
    finished: bool,
}

fn settle(
    catalog: &mut Catalog,
    root: &Root,
    tx: &Pending,
    kind: Kind,
    result: Resolution,
) -> Result<()> {
    let mut state = catalog.state.clone();
    state.pending = None;
    if result.finished {
        let mut slot = tx.next.clone();
        if let Some(active) = slot.as_mut().and_then(|slot| slot.active.as_mut()) {
            active.owner = layout::owner(kind, &tx.chain, result.view.stamp())?;
        }
        state.change_slot(&tx.id, tx.app, slot)?;
    } else {
        state.serial += 1;
    }
    let dir = result.view.dir.as_ref().context(CHANGED)?;
    if let Some(temp) = result.temporary {
        dir.unlink(&tx.temp(), &temp, LIMIT)?;
    }
    let last = tx.inspect(root, kind)?;
    ensure!(
        last.finished == result.finished && last.view.stamp() == result.view.stamp(),
        CHANGED
    );
    catalog.persist(state)?;
    if kind == Kind::Skill
        && ((result.finished && tx.remove_dir) || (!result.finished && tx.made_dir))
    {
        // Only remove an empty leaf created by us. Extra user files win.
        let _ = root.remove_empty_skill(&tx.id, &tx.chain);
    }
    Ok(())
}

fn prepare(
    catalog: &mut Catalog,
    root: &Root,
    id: &str,
    before: &View,
    output: Option<&str>,
    next: Option<Slot>,
) -> Result<(Pending, Kind, Dir)> {
    let item = catalog.state.item(id)?;
    let kind = item.kind;
    let actual = root.read(kind, id)?;
    ensure!(
        actual.chain == before.chain && actual.stamp() == before.stamp() && !actual.extra,
        CHANGED
    );
    let located = if actual.dir.is_none() {
        root.locate(kind, id, Some(&actual.chain))?
    } else {
        actual
    };
    ensure!(
        located.chain.starts_with(&before.chain)
            && located.stamp() == before.stamp()
            && !located.extra,
        CHANGED
    );
    let tx = Pending {
        app: root.app,
        id: id.into(),
        root: root.key.clone(),
        next,
        nonce: Uuid::new_v4(),
        chain: located.chain,
        before: before.stamp().cloned(),
        after: output.map(sha),
        staged: None,
        made_dir: before.dir.is_none(),
        remove_dir: kind == Kind::Skill
            && output.is_none()
            && item.active(root.app).is_some_and(|copy| copy.created),
    };
    let mut state = catalog.state.clone();
    state.pending = Some(tx.clone());
    catalog.persist(state)?;
    Ok((tx, kind, located.dir.context(CHANGED)?))
}

pub(super) fn apply(
    catalog: &mut Catalog,
    root: &Root,
    id: &str,
    before: View,
    output: Option<String>,
    next: Option<Slot>,
) -> Result<()> {
    let (mut tx, kind, dir) = prepare(catalog, root, id, &before, output.as_deref(), next)?;
    tx.stage(catalog, &dir, output.as_deref())
        .context(INCOMPLETE)?;
    // A root or skill directory could have been renamed while staging.
    let checked = tx.inspect(root, kind).context(INCOMPLETE)?;
    ensure!(
        !checked.finished && checked.temporary == tx.staged,
        INCOMPLETE
    );
    let written = tx.write(&dir, kind);
    let resolution = tx.inspect(root, kind).context(INCOMPLETE)?;
    let finished = resolution.finished;
    settle(catalog, root, &tx, kind, resolution).context(INCOMPLETE)?;
    written.context("写入未完成，请核对实际状态")?;
    ensure!(finished, CHANGED);
    Ok(())
}

pub fn recover(
    catalog: &mut Catalog,
    root: Option<&Root>,
    call: &Call,
    app: App,
    keep: bool,
) -> Result<Value> {
    let tx = catalog
        .state
        .pending
        .clone()
        .context("本机没有待核对的发布")?;
    ensure!(app == tx.app, "请在原应用上核对未完成的发布");
    let kind = catalog.state.item(&tx.id)?.kind;
    let resolution = if keep {
        None
    } else {
        Some(tx.inspect(root.context(CHANGED)?, kind).context(
            "文件、目录或临时副本已变化，请核对本机文件。可选择保留全部文件并放弃此项托管",
        )?)
    };
    let action = match &resolution {
        Some(r) if r.finished => "finish",
        Some(_) => "cancel",
        None => "keep_files",
    };
    let mut report = json!({"status":"preview","scope":"user","app":app,"id":tx.id,"action":action,
        "pending":tx.summary(),"expect":fingerprint(&(&tx,action,resolution.as_ref().map(|r|(r.view.stamp(),&r.temporary))))?});
    if call.phase == Phase::Preview {
        return Ok(report);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&report),
        CHANGED
    );
    if let Some(result) = resolution {
        settle(catalog, root.context(CHANGED)?, &tx, kind, result).context(INCOMPLETE)?;
    } else {
        let mut state = catalog.state.clone();
        state.pending = None;
        state.change_slot(&tx.id, app, None)?;
        catalog.persist(state)?;
    }
    report["status"] = json!("applied");
    Ok(report)
}

#[cfg(test)]
mod tests;
