//! Default CLI layouts only. An explicit application home is the complete
//! native root, never a path passed by a Web form or a staged document.
use crate::{
    catalog::{App, Copy, Item, Kind, State},
    files::{Blob, Dir, Stamp, fingerprint},
};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
};

pub(super) const LIMIT: usize = 512 * 1024;

fn native_home(app: App) -> Result<PathBuf> {
    let (preferred, fallback, default) = match app {
        App::Codex => ("AGENTDROME_CODEX_HOME", "CODEX_HOME", ".codex"),
        App::Agy => ("AGENTDROME_AGY_HOME", "GEMINI_CLI_HOME", ".gemini"),
    };
    let home = PathBuf::from(env::var_os("HOME").context("缺少用户目录")?);
    let path = env::var_os(preferred)
        .or_else(|| env::var_os(fallback))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(default));
    ensure!(
        path.is_absolute() && path != home && !home.starts_with(&path),
        "应用默认目录无效"
    );
    Ok(path)
}

pub(crate) struct Root {
    pub app: App,
    pub key: String,
    dir: Dir,
    path: PathBuf,
}

pub(super) struct View {
    pub chain: Vec<String>,
    pub dir: Option<Dir>,
    pub file: Option<Blob>,
    pub extra: bool,
}

impl View {
    pub fn stamp(&self) -> Option<&Stamp> {
        self.file.as_ref().map(|b| &b.stamp)
    }

    pub fn text(&self) -> &str {
        self.file.as_ref().map_or("", |b| b.text.as_str())
    }

    pub fn owner(&self, kind: Kind) -> Result<String> {
        owner(kind, &self.chain, self.stamp())
    }
}

pub(super) fn owner(kind: Kind, chain: &[String], stamp: Option<&Stamp>) -> Result<String> {
    // Several managed prompts share the same AGENTS.md inode. Preserve edits
    // outside their exact blocks, even when the editor saved by replacement.
    match kind {
        Kind::Prompt => fingerprint(&chain),
        Kind::Skill => fingerprint(&(chain, stamp.context("缺少技能文件")?)),
    }
}

impl Root {
    pub fn open(app: App, state_home: &Path) -> Result<Self> {
        let path = native_home(app)?;
        let other = if app == App::Codex {
            App::Agy
        } else {
            App::Codex
        };
        let other = native_home(other)?;
        ensure!(
            [state_home, other.as_path()]
                .into_iter()
                .all(|other| !path.starts_with(other) && !other.starts_with(&path)),
            "原生目录与其他应用或宿主状态目录重叠"
        );
        Self::at(app, path)
    }

    pub(super) fn at(app: App, path: PathBuf) -> Result<Self> {
        let dir = Dir::open(&path, false).context("请先核对已存在的应用根目录、权限和链接")?;
        let key = fingerprint(&(app, &path, dir.id()?))?;
        Ok(Self {
            app,
            key,
            dir,
            path,
        })
    }

    fn parts<'a>(&self, kind: Kind, id: &'a str) -> Vec<&'a str> {
        let mut parts = vec![];
        if self.app == App::Agy {
            parts.push("config");
        }
        if kind == Kind::Skill {
            parts.extend(["skills", id]);
        }
        parts
    }

    pub(super) fn relative(&self, kind: Kind, id: &str) -> String {
        let mut parts = self.parts(kind, id);
        parts.push(kind.target_file());
        parts.join("/")
    }

    fn walk(
        &self,
        parts: &[&str],
        create_after: Option<&[String]>,
    ) -> Result<(Vec<String>, Option<Dir>)> {
        ensure!(
            Dir::open(&self.path, false)?.id()? == self.dir.id()?,
            "应用根目录已被替换"
        );
        let mut chain = vec![self.dir.id()?];
        let mut dir = self.dir.duplicate()?;
        for name in parts {
            // Reuse only the parents actually seen during preview. mkdirat
            // must return EEXIST if a different process filled the gap.
            dir = if create_after.is_some_and(|seen| chain.len() >= seen.len()) {
                dir.mkdir(name)?
            } else if let Some(child) = dir.child(name, false)? {
                child
            } else {
                return Ok((chain, None));
            };
            let key = dir.id()?;
            if let Some(expected) = create_after.and_then(|seen| seen.get(chain.len())) {
                ensure!(expected == &key, "目录已被替换");
            }
            chain.push(key);
        }
        Ok((chain, Some(dir)))
    }

    pub(super) fn read(&self, kind: Kind, id: &str) -> Result<View> {
        self.locate(kind, id, None)
    }

    pub(super) fn locate(
        &self,
        kind: Kind,
        id: &str,
        create_after: Option<&[String]>,
    ) -> Result<View> {
        let (chain, dir) = self.walk(&self.parts(kind, id), create_after)?;
        let name = kind.target_file();
        let mut file = None;
        let mut extra = false;
        if let Some(location) = &dir {
            file = location.read(name, LIMIT, false)?;
            ensure!(
                file.as_ref().is_none_or(|f| !f.text.contains('\0')),
                "原生文件不是可合并的文本"
            );
            extra = kind == Kind::Skill && !location.contains_only(&[name])?;
        }
        Ok(View {
            chain,
            dir,
            file,
            extra,
        })
    }

    pub(super) fn remove_empty_skill(&self, id: &str, chain: &[String]) -> Result<()> {
        let parts = self.parts(Kind::Skill, id);
        let (parents, dir) = self.walk(&parts[..parts.len() - 1], None)?;
        ensure!(
            chain.len() == parents.len() + 1 && chain.starts_with(&parents),
            "技能目录归属已变化"
        );
        dir.context("技能父目录不存在")?
            .remove_empty(id, chain.last().unwrap())
    }

    pub fn inventory(root: Option<&Root>, app: App, state: &State) -> Vec<Value> {
        // All prompt entries refer to a single file. Read it once so one
        // response cannot describe several generations of that file.
        let mut prompts = None;
        state
            .items
            .iter()
            .map(|(id, item)| {
                let mut result = item.summary(id, app);
                let status = root.and_then(|root| {
                    let skill;
                    let view = match item.kind {
                        Kind::Prompt => prompts
                            .get_or_insert_with(|| root.read(item.kind, id).ok())
                            .as_ref()?,
                        Kind::Skill => {
                            skill = root.read(item.kind, id).ok()?;
                            &skill
                        }
                    };
                    root.status(id, item, view).ok()
                });
                result["status"] = json!(status.unwrap_or("unavailable"));
                result
            })
            .collect()
    }

    pub(super) fn status(&self, id: &str, item: &Item, view: &View) -> Result<&'static str> {
        if item
            .apps
            .get(&self.app)
            .is_some_and(|slot| slot.root != self.key)
        {
            return Ok("unavailable");
        }
        let Some(active) = item.active(self.app) else {
            let conflict = match item.kind {
                Kind::Skill => view.file.is_some() || view.extra,
                Kind::Prompt => view.text().contains(&marker(id)),
            };
            return Ok(if conflict { "conflict" } else { "disabled" });
        };
        if view.file.is_none() {
            return Ok("missing");
        }
        let same = match item.kind {
            Kind::Skill => !view.extra && view.text() == active.record.content,
            Kind::Prompt => owns(view.text(), id, active),
        };
        Ok(if !same || view.owner(item.kind)? != active.owner {
            "modified"
        } else if item.current.revision != active.record.revision {
            "outdated"
        } else {
            "enabled"
        })
    }

    pub(super) fn created(&self, state: &State, view: &View, kind: Kind) -> bool {
        match kind {
            Kind::Skill => view.dir.is_none(),
            Kind::Prompt => {
                view.file.is_none()
                    || state.items.iter().any(|(id, item)| {
                        item.kind == Kind::Prompt
                            && item
                                .apps
                                .get(&self.app)
                                .filter(|slot| slot.root == self.key)
                                .and_then(|slot| slot.active.as_ref())
                                .is_some_and(|active| {
                                    active.created && owns(view.text(), id, active)
                                })
                    })
            }
        }
    }
}

fn marker(id: &str) -> String {
    format!("<!-- agentdrome:prompt:{id}:")
}

fn owns(text: &str, id: &str, active: &Copy) -> bool {
    text.matches(&marker(id)).count() == 2 && text.contains(&active.record.block(id))
}
