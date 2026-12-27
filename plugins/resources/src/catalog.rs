//! The shared directory contains the latest template plus the independently
//! deployed and previous revisions per application. It never contains native
//! AGENTS.md text written by a user.
mod document;
mod source;
pub use document::{Kind, Record, diff, valid_name};
pub use source::{Import, Save, check};

use crate::{
    deployment::Pending,
    files::{Dir, Stamp, digest},
};
use agentdrome_plugin_sdk::valid_id;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const STATE_FILE: &str = "catalog.json";
const MAX_STATE: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 128;
const LIMIT: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum App {
    Codex,
    Agy,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Copy {
    pub record: Record,
    // Prompt: file was absent before the first block. Skill: directory was
    // created by us. Never delete a pre-existing empty file or directory.
    pub created: bool,
    pub owner: String,
}

/// Remember where a disabled block belonged, without retaining any of
/// the user's paragraphs. Never guess an insertion point after edits.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptPosition {
    pub offset: usize,
    pub before: String,
    pub after: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Undo {
    pub receipt: String,
    pub previous: Option<Copy>,
    pub position: Option<PromptPosition>,
}

impl Undo {
    pub fn summary(&self) -> Value {
        json!({"receipt":self.receipt,"previous":self.previous.as_ref().map(|p|p.record.summary())})
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub root: String,
    pub active: Option<Copy>,
    pub undo: Option<Undo>,
}

impl Slot {
    fn validate(&self, id: &str, item: &Item) -> Result<()> {
        ensure!(
            digest(&self.root) && (self.active.is_some() || self.undo.is_some()),
            "无效的应用记录"
        );
        if let Some(undo) = &self.undo {
            ensure!(
                digest(&undo.receipt)
                    && undo.position.is_some()
                        == (item.kind == Kind::Prompt && self.active.is_none())
                    && undo
                        .position
                        .as_ref()
                        .is_none_or(|p| digest(&p.before) && p.after.as_deref().is_none_or(digest))
                    && undo.previous.as_ref().map(|p| &p.record)
                        != self.active.as_ref().map(|p| &p.record),
                "无效回退凭据"
            );
        }
        for deployed in self
            .active
            .iter()
            .chain(self.undo.iter().flat_map(|u| u.previous.iter()))
        {
            ensure!(digest(&deployed.owner), "无效文件记录");
            deployed
                .record
                .validate(id, item.kind, item.current.revision)?;
            ensure!(
                deployed.record.revision != item.current.revision
                    || deployed.record == item.current,
                "目录修订冲突"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub kind: Kind,
    pub current: Record,
    pub apps: BTreeMap<App, Slot>,
}

impl Item {
    pub fn active(&self, app: App) -> Option<&Copy> {
        self.apps.get(&app)?.active.as_ref()
    }

    pub fn enabled_apps(&self) -> Vec<App> {
        self.apps
            .iter()
            .filter_map(|(&app, slot)| slot.active.as_ref().map(|_| app))
            .collect()
    }

    pub fn summary(&self, id: &str, app: App) -> Value {
        let mut view = self.current.summary();
        view["id"] = json!(id);
        view["kind"] = json!(self.kind);
        view["enabled_apps"] = json!(self.enabled_apps());
        view["enabled"] = json!(self.active(app).is_some());
        view["deployed"] = json!(self.active(app).map(|active| active.record.summary()));
        view["rollback"] = json!(
            self.apps
                .get(&app)
                .and_then(|s| s.undo.as_ref())
                .map(Undo::summary)
        );
        view
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    schema: u8,
    pub node: String,
    pub serial: u64,
    pub items: BTreeMap<String, Item>,
    pub pending: Option<Pending>,
}

impl State {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1
                && valid_id(&self.node)
                && self.items.len() <= MAX_ITEMS
                && self.serial <= LIMIT,
            "无效的资源目录"
        );
        for (id, item) in &self.items {
            ensure!(valid_name(id), "资源 ID 无效");
            item.current.validate(id, item.kind, self.serial)?;
            for slot in item.apps.values() {
                slot.validate(id, item)?;
            }
        }
        if let Some(tx) = &self.pending {
            ensure!(self.serial < LIMIT, "目录修订号已用完");
            let item = self.item(&tx.id)?;
            tx.validate(item)?;
            if let Some(next) = &tx.next {
                next.validate(&tx.id, item)?;
            }
        }
        Ok(())
    }

    pub fn item(&self, id: &str) -> Result<&Item> {
        self.items.get(id).context("资源不存在，请刷新目录")
    }

    pub fn selected(&self, id: &str, revision: u64) -> Result<&Item> {
        let item = self.item(id)?;
        ensure!(
            revision == item.current.revision,
            "资源修订号已改变，请刷新目录"
        );
        Ok(item)
    }

    pub fn change_slot(&mut self, id: &str, app: App, slot: Option<Slot>) -> Result<()> {
        let item = self.items.get_mut(id).context("未找到目标资源")?;
        match slot {
            Some(next) => {
                item.apps.insert(app, next);
            }
            None => {
                item.apps.remove(&app);
            }
        }
        self.serial += 1;
        Ok(())
    }

    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let text = serde_json::to_string(self)?;
        // Do not start a transaction unless its second journal entry, which
        // adds the staged file identity, will also fit.
        let extra = self.pending.as_ref().map_or(0, Pending::reserve);
        ensure!(text.len() + extra <= MAX_STATE, "资源目录容量已满");
        Ok(text)
    }
}

pub struct Catalog {
    pub dir: Dir,
    path: PathBuf,
    writable: bool,
    stamp: Option<Stamp>,
    pub state: State,
}

impl Catalog {
    pub fn open(data: &Path, node: &str, writable: bool) -> Result<Self> {
        let dir = Dir::open(data, true).context("需要当前用户的私有插件目录")?;
        dir.lock(writable)?;
        let blob = dir
            .read(STATE_FILE, MAX_STATE, true)
            .context("无法安全读取资源目录")?;
        let state = match &blob {
            None => State {
                schema: 1,
                node: node.into(),
                serial: 0,
                items: BTreeMap::new(),
                pending: None,
            },
            Some(blob) => {
                ensure!(
                    blob.stamp.mode == 0o600,
                    "资源目录登记文件应为当前用户私有可读写文件"
                );
                let state: State =
                    serde_json::from_str(&blob.text).context("资源目录损坏，已停止写入")?;
                ensure!(state.encode()? == blob.text, "目录格式或内容已被外部更改");
                state
            }
        };
        ensure!(
            state.node == node && valid_id(node),
            "资源目录与本机身份不匹配"
        );
        Ok(Self {
            dir,
            path: data.into(),
            writable,
            state,
            stamp: blob.map(|b| b.stamp),
        })
    }

    fn check_location(&self) -> Result<()> {
        ensure!(
            Dir::open(&self.path, true)?.id()? == self.dir.id()?,
            "资源目录已被替换"
        );
        Ok(())
    }

    pub fn persist(&mut self, state: State) -> Result<()> {
        ensure!(self.writable, "只读操作无法写入目录");
        self.check_location()?;
        ensure!(state.node == self.state.node, "资源目录与本机身份不匹配");
        let text = state.encode()?;
        self.stamp = Some(
            self.dir
                .replace(STATE_FILE, self.stamp.as_ref(), &text, MAX_STATE)
                .context("目录登记未完成，请核对资源与未完成的操作")?,
        );
        self.check_location()?;
        self.state = state;
        Ok(())
    }
}
