//! Imported copies are immutable text plus reversible flags. A live entry's
//! private state contains only flags. Its log is never moved, opened for
//! writing, indexed in a database or supplied to another plugin.
use crate::{
    files::{self, Native, Private, Source, Stamp},
    model::{Bundle, Entry, Flags, digest},
    rollout,
};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    flags: Flags,
    #[serde(skip_serializing_if = "Option::is_none")]
    bundle: Option<Bundle>,
}

fn load(private: &Private, path: &Path) -> Result<Option<(Stored, Stamp)>> {
    let Some((bytes, stamp)) = private.read(path)? else {
        return Ok(None);
    };
    let value: Stored = serde_json::from_slice(&bytes)?;
    ensure!(
        value.version == 1 && value.flags.generation > 0,
        "无效阅读器状态"
    );
    Ok(Some((value, stamp)))
}

pub struct Document {
    pub entry: Entry,
    path: PathBuf,
    original: Option<Stamp>,
    content: String,
}

fn revision(id: &str, content: &str, updated: i64, flags: Flags) -> Result<String> {
    Ok(digest(serde_json::to_vec(&(id, content, updated, flags))?))
}

pub fn live(
    private: &Private,
    native: &Native,
    source: &Source,
    consumed: &mut u64,
) -> Result<Document> {
    let parsed = native.read(source, |f| rollout::load(f, source, consumed))?;
    let native_archived = source.path.starts_with("archived_sessions");
    let id = &source.id;
    // An unrelated replacement log reusing a path must not inherit the label.
    let path = PathBuf::from(format!(
        "{}.{}.json",
        id,
        digest(&parsed.session.session_id)
    ));
    let (flags, original) = match load(private, &path)? {
        None => (Flags::initial(native_archived), None),
        Some((stored, stamp)) => {
            ensure!(
                !stored.flags.hidden && stored.bundle.is_none(),
                "无效归档标志"
            );
            (stored.flags, Some(stamp))
        }
    };
    let revision = revision(id, &parsed.sha256, parsed.session.updated_at, flags)?;
    Ok(Document {
        entry: Entry {
            id: id.clone(),
            session: parsed.session,
            flags,
            native_archived,
            bytes: source.stamp.size,
            partial: parsed.partial,
            revision,
        },
        path,
        original,
        content: parsed.sha256,
    })
}

fn imported(private: &Private, id: &str, new: Option<Bundle>) -> Result<Document> {
    ensure!(files::valid_id(id) && id.starts_with("i-"), "无效副本 ID");
    let path = PathBuf::from(format!("{id}.json"));
    let (flags, bundle, original) = match load(private, &path)? {
        Some((stored, stamp)) => {
            let bundle = stored.bundle.context("缺少对话副本")?;
            bundle.validate()?;
            (stored.flags, bundle, Some(stamp))
        }
        None => (Flags::initial(false), new.context("找不到副本")?, None),
    };
    ensure!(bundle.sha256 == id[2..], "副本标识不匹配");
    let revision = revision(id, &bundle.sha256, bundle.session.updated_at, flags)?;
    Ok(Document {
        entry: Entry {
            id: id.to_owned(),
            session: bundle.session,
            flags,
            native_archived: false,
            bytes: original.map_or(0, |s| s.size),
            partial: false,
            revision,
        },
        path,
        original,
        content: bundle.sha256,
    })
}

pub fn existing(private: &Private, id: &str) -> Result<Document> {
    imported(private, id, None).context("无法读取导入副本，请检查副本和权限")
}

pub enum Change {
    Import,
    Archive(bool),
    Hide(bool),
}

pub fn import(private: &Private, call: &Call, bundle: Bundle) -> Result<Value> {
    bundle.validate()?;
    let id = format!("i-{}", bundle.sha256);
    let doc = imported(private, &id, Some(bundle)).context("已有副本无法核实，未覆盖")?;
    doc.change(private, call, Change::Import)
}

impl Document {
    pub fn change(self, private: &Private, call: &Call, change: Change) -> Result<Value> {
        let mut flags = self.entry.flags;
        let (action, changed) = match change {
            Change::Import => ("import", self.original.is_none()),
            Change::Archive(archived) => {
                flags.archived = archived;
                ("archive", self.entry.flags.archived != archived)
            }
            Change::Hide(hidden) => {
                ensure!(self.entry.imported(), "仅导入副本可隐藏或恢复");
                flags.hidden = hidden;
                ("hide", self.entry.flags.hidden != hidden)
            }
        };
        if changed {
            flags.generation = flags.generation.checked_add(1).context("修订已达上限")?;
        }
        let revision = revision(
            &self.entry.id,
            &self.content,
            self.entry.session.updated_at,
            flags,
        )?;
        // No title, text, original session ID or machine path in the write plan.
        let result = json!({"action":action,"id":self.entry.id,"revision":revision,
            "changed":changed,"archived":flags.archived,"hidden":flags.hidden,"native_modified":false});
        if call.phase == Phase::Preview {
            return Ok(result);
        }
        ensure!(
            call.phase == Phase::Apply && call.preview.as_ref() == Some(&result),
            "会话或目标副本已变化，请重新预览"
        );
        if changed {
            let bundle = if self.entry.imported() {
                Some(Bundle::export(self.entry.session)?)
            } else {
                None
            };
            let record = serde_json::to_vec(&Stored {
                version: 1,
                flags,
                bundle,
            })?;
            private
                .publish(&self.path, &record, self.original)
                .context("写入或回读未完成，请重新核对阅读器状态")?;
        }
        Ok(result)
    }
}
