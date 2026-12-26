//! App-scoped metadata. No database or files are created during preview.
use super::{
    history::Change,
    model::{self, Item, MAX_REV},
};
use agentdrome_platform::{
    files::{atomic_json, read_owned},
    launch::Project,
};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_RECIPES: usize = 128;
pub const MAX_CHANGES: usize = 256;
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub project: Option<Project>,
    pub revision: u64,
    pub inherit: bool,
    pub items: Vec<Item>,
}
impl Recipe {
    fn path(&self) -> Option<&Path> {
        self.project.as_ref().map(|p| p.path.as_path())
    }
    fn describe(&self) -> Value {
        json!({"workspace":self.path(),"revision":self.revision,"inherit":self.inherit,"items":self.items})
    }
    fn check_parent(&self, global: &[Item]) -> Result<()> {
        // Check only the intended slots, even if the project is on an
        // unmounted volume. An independent recipe never sees global items.
        if self.inherit {
            for item in &self.items {
                ensure!(
                    !global
                        .iter()
                        .any(|parent| parent.slot() == item.slot() && parent.kind != item.kind),
                    "同一资源 ID 的项目与全局类型冲突，请核对继承关系"
                );
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Store {
    schema: u8,
    pub node: String,
    pub app: String,
    serial: u64,
    recipes: Vec<Recipe>,
    pub history: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub workspace: Option<PathBuf>,
    pub if_revision: u64,
    pub if_global_revision: Option<u64>,
    pub inherit: Option<bool>,
    pub items: Option<Vec<Item>>,
}

#[derive(Serialize)]
pub struct Selection {
    pub project: Option<Project>,
    pub revision: u64,
    pub global_revision: u64,
    pub items: Vec<(&'static str, Item)>,
}

fn inspect(path: &Path) -> Result<Project> {
    let project = Project::inspect(path.to_owned())?;
    ensure!(
        path.canonicalize()?.as_os_str() == path.as_os_str(),
        "项目路径必须为规范路径"
    );
    Ok(project)
}

impl Store {
    fn file(ctx: &Context, app: &str) -> PathBuf {
        ctx.data_dir().join(format!("projects-{app}.json"))
    }

    pub fn read(ctx: &Context, app: &str, node: &str) -> Result<Self> {
        let file = Self::file(ctx, app);
        match file.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    schema: 1,
                    node: node.to_owned(),
                    app: app.to_owned(),
                    serial: 0,
                    recipes: vec![],
                    history: vec![],
                });
            }
            Err(e) => return Err(e.into()),
            Ok(md) => ensure!(
                md.is_file() && md.nlink() == 1 && md.mode() & 0o077 == 0,
                "项目数据必须为私有文件"
            ),
        }
        let state: Self = serde_json::from_slice(&read_owned(&file, MAX_BYTES)?)
            .context("无法读取本机项目数据，已保留原文件")?;
        ensure!(
            state.app == app && state.node == node,
            "项目数据归属不匹配，请使用公开引用包"
        );
        state.validate()?;
        Ok(state)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1
                && self.serial <= MAX_REV
                && self.recipes.len() <= MAX_RECIPES
                && self.history.len() <= MAX_CHANGES,
            "项目数据格式或容量有误"
        );
        let mut paths = BTreeSet::new();
        for recipe in &self.recipes {
            let path = recipe.path();
            ensure!(
                paths.insert(path)
                    && (1..=self.serial).contains(&recipe.revision)
                    && path.map_or(!recipe.inherit, Path::is_absolute),
                "项目记录冲突"
            );
            model::validate(&recipe.items, path.is_some())?;
        }
        let mut ids = BTreeSet::new();
        ensure!(
            self.history
                .iter()
                .all(|r| ids.insert(r.receipt) && r.valid()),
            "项目操作记录有误"
        );
        Ok(())
    }

    pub fn persist(&self, ctx: &Context) -> Result<()> {
        self.validate()?;
        ensure!(
            serde_json::to_vec(self)?.len() <= MAX_BYTES,
            "项目数据超出容量"
        );
        atomic_json(&Self::file(ctx, &self.app), self)?;
        ensure!(
            Self::read(ctx, &self.app, &self.node)? == *self,
            "项目状态回读不一致"
        );
        Ok(())
    }

    pub fn get(&self, workspace: Option<&Path>) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.path() == workspace)
    }

    fn revision(&self, workspace: Option<&Path>) -> u64 {
        self.get(workspace).map_or(0, |r| r.revision)
    }

    pub fn list(&self) -> Result<Value> {
        let rows = self
            .recipes
            .iter()
            .map(|recipe| {
                let mut row = recipe.describe();
                row["workspace_changed"] = json!(
                    recipe
                        .project
                        .as_ref()
                        .is_some_and(|p| inspect(&p.path).as_ref().ok() != Some(p))
                );
                row
            })
            .collect::<Vec<_>>();
        Ok(json!({"app":self.app,"global_revision":self.revision(None),"profiles":rows}))
    }

    pub fn select(&self, workspace: Option<&Path>) -> Result<Selection> {
        let project = workspace.map(inspect).transpose()?;
        let selected = self.get(workspace);
        if let Some(s) = selected {
            ensure!(
                s.project == project,
                "工作区目录已更换，请先移除旧组合再保存"
            );
        }
        let mut entries = BTreeMap::new();
        if (selected.is_none_or(|r| r.inherit) || workspace.is_none())
            && let Some(global) = self.get(None)
        {
            if let Some(local) = selected {
                local.check_parent(&global.items)?;
            }
            for item in &global.items {
                entries.insert(item.slot(), ("global", item.clone()));
            }
        }
        if workspace.is_some()
            && let Some(local) = selected
        {
            for item in &local.items {
                entries.insert(item.slot(), ("workspace", item.clone()));
            }
        }
        Ok(Selection {
            project,
            revision: self.revision(workspace),
            global_revision: self.revision(None),
            items: entries.into_values().collect(),
        })
    }

    pub fn edit(&mut self, ctx: &Context, call: &Call) -> Result<Value> {
        let edit: Edit = model::input(&call.input)?;
        ensure!(
            (call.capability == "projects.save") == edit.items.is_some()
                && (edit.items.is_some() || edit.inherit.is_none()),
            "请核对保存或移除参数"
        );
        self.change(ctx, call, edit, None)
    }

    pub fn change(
        &mut self,
        ctx: &Context,
        call: &Call,
        edit: Edit,
        import: Option<Value>,
    ) -> Result<Value> {
        let path = edit.workspace.as_deref();
        let current = self.get(path).cloned();
        ensure!(
            self.revision(path) == edit.if_revision
                && edit.if_global_revision == path.map(|_| self.revision(None)),
            "工作区或全局组合已变化，请重新核对修订"
        );
        let revision = self
            .serial
            .checked_add(1)
            .filter(|v| *v <= MAX_REV)
            .context("项目修订已达上限")?;
        let next = if let Some(items) = edit.items {
            model::validate(&items, path.is_some())?;
            ensure!(
                path.is_some() || edit.inherit.is_none(),
                "全局组合不能设置继承"
            );
            let project = path.map(inspect).transpose()?;
            if project.is_none() {
                for local in &self.recipes {
                    local.check_parent(&items)?;
                }
            }
            ensure!(
                current.as_ref().is_none_or(|c| c.project == project),
                "目录已更换，请先移除旧组合"
            );
            let inherit = path.is_some()
                && edit
                    .inherit
                    .unwrap_or_else(|| current.as_ref().is_none_or(|r| r.inherit));
            Some(Recipe {
                project,
                revision,
                inherit,
                items,
            })
        } else {
            ensure!(current.is_some(), "找不到待删除的项目组合");
            None
        };
        let preview = json!({"app":self.app,"workspace":path,"safe":true,"global_revision":self.revision(None),
            "before":current.as_ref().map(Recipe::describe),"after":next.as_ref().map(Recipe::describe),
            "identity":model::digest(&next),"import":import,"native_changes":false,
            "message":"仅保存或移除本机引用。请另行核对并逐项应用，不改变客户端配置、授权或登录。"});
        self.recipes.retain(|r| r.path() != path);
        if let Some(recipe) = next {
            self.recipes.push(recipe);
            self.select(path)?;
        }
        self.serial = revision;
        self.validate()?;
        if call.phase == Phase::Preview {
            return Ok(preview);
        }
        ensure!(
            call.preview.as_ref() == Some(&preview),
            "项目或目录已变化，请重新预演"
        );
        self.persist(ctx)?;
        Ok(
            json!({"status":"saved","app":self.app,"workspace":path,"revision":self.revision(path),
            "global_revision":self.revision(None),"native_changes":false}),
        )
    }
}
