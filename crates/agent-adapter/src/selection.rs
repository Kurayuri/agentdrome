//! Back up the managed pointer, never the client's home or login files.
//! A native adapter may attach a limited, private patch for its own settings.
use crate::provider::{Binding, Provider};
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path};
use uuid::Uuid;

pub(crate) const FOLDER: &str = "selection-history";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Change {
    before: Option<Binding>,
    after: Option<Binding>,
}
impl Change {
    fn read(dir: &Path, next: Option<&Provider>) -> Result<Self> {
        Ok(Self {
            before: Binding::read(dir)?,
            after: next.map(|p| Binding {
                provider_id: p.id.clone(),
                revision: p.revision,
            }),
        })
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Backup {
    pub(crate) id: Uuid,
    at_micros: i64,
    app: String,
    selection: Change,
    details: Option<Value>,
}

impl Backup {
    pub(crate) fn validate(
        &self,
        app: &str,
        patch: impl FnOnce(&Value) -> Result<()>,
    ) -> Result<()> {
        ensure!(self.app == app && self.at_micros >= 0, "受管备份来源无效");
        for item in [&self.selection.before, &self.selection.after]
            .into_iter()
            .flatten()
        {
            item.validate()?;
        }
        if let Some(details) = &self.details {
            patch(details)?;
        }
        Ok(())
    }

    pub(crate) fn read(dir: &Path, id: Uuid, app: &str) -> Result<Self> {
        let folder = dir.join(FOLDER);
        ensure!(folder.canonicalize()? == folder, "备份目录无效");
        let file = folder.join(format!("{id}.json"));
        let record: Backup = serde_json::from_slice(&read_owned(&file, 64 * 1024)?)?;
        ensure!(record.id == id && record.app == app, "备份标识无效");
        Ok(record)
    }

    fn summary(&self, active: &Option<Binding>) -> Value {
        json!({"id":self.id,"at":self.at_micros/1_000_000,"selection":self.selection,
            "scope":if self.details.is_some(){"new_threads"}else{"managed_cli"},
            "selection_matches":self.selection.after==*active})
    }
}

pub fn history(ctx: &Context, call: &Call) -> Result<Value> {
    ensure!(call.instance == "default", "请选择默认实例");
    let dir = &crate::managed::state(ctx.data_dir())?;
    let active = Binding::read(dir)?;
    let folder = dir.join(FOLDER);
    let mut backups = Vec::new();
    let mut unreadable = 0;
    if folder.try_exists()? {
        ensure!(folder.canonicalize()? == folder, "备份目录无效");
        for item in fs::read_dir(folder)? {
            let path = item?.path();
            if path.extension().is_some_and(|ext| ext == "json")
                && let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| Uuid::parse_str(s).ok())
            {
                match Backup::read(dir, id, &call.app) {
                    Ok(backup) => backups.push((backup.at_micros, backup.summary(&active))),
                    Err(_) => unreadable += 1,
                }
            }
        }
    }
    backups.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let count = backups.len();
    let rows: Vec<_> = backups.into_iter().take(100).map(|(_, row)| row).collect();
    Ok(json!({"app":call.app,"active":active,"backups":rows,"total":count,"unreadable":unreadable}))
}

pub fn describe(ctx: &Context, plan: &mut Value, next: Option<&Provider>) -> Result<()> {
    plan["selection"] = json!(Change::read(&crate::managed::state(ctx.data_dir())?, next)?);
    Ok(())
}

pub fn save(
    ctx: &Context,
    call: &Call,
    plan: &Value,
    next: Option<&Provider>,
    details: Option<Value>,
) -> Result<Uuid> {
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(plan),
        "选择或供应商已改变，请重新预览"
    );
    let dir = &crate::managed::state(ctx.data_dir())?;
    let selection = Change::read(dir, next)?;
    ensure!(
        plan["selection"] == json!(selection),
        "受管选择已改变，请重新预览"
    );
    let folder = dir.join(FOLDER);
    ensure_private_dir(&folder)?;
    let id = Uuid::new_v4();
    let backup = Backup {
        id,
        at_micros: Utc::now().timestamp_micros(),
        app: call.app.clone(),
        selection,
        details,
    };
    atomic_json(&folder.join(format!("{id}.json")), &backup)?;
    ensure!(Backup::read(dir, id, &call.app)? == backup, "无法验证备份");
    Ok(id)
}

pub struct Rollback {
    pub previous: Option<Provider>,
    pub details: Option<Value>,
    pub preview: Value,
}

impl Rollback {
    pub fn load(ctx: &mut Context, call: &Call) -> Result<Self> {
        ensure!(call.instance == "default", "请选择默认实例");
        let id = Uuid::parse_str(call.input["id"].as_str().context("缺少备份 ID")?)?;
        let dir = crate::managed::state(ctx.data_dir())?;
        let saved = Backup::read(&dir, id, &call.app)?;
        let active = Binding::read(&dir)?;
        ensure!(
            active == saved.selection.after,
            "受管选择已改变，不能覆盖后续变更"
        );
        let previous = if let Some(binding) = saved.selection.before {
            let p = Provider::lookup(ctx, &call.app, &binding.provider_id)?;
            ensure!(
                p.revision == binding.revision,
                "原供应商修订已改变，请重新启用"
            );
            Some(p)
        } else {
            None
        };
        let mut preview = json!({"id":id,"app":call.app,"status":"preview",
            "scope":if saved.details.is_some(){"new_threads"}else{"managed_cli"},
            "message":"只恢复已核对的受管选择和列出的配置字段，保留其他设置与登录信息。"});
        describe(ctx, &mut preview, previous.as_ref())?;
        Ok(Self {
            previous,
            details: saved.details,
            preview,
        })
    }

    pub fn finish(
        mut self,
        ctx: &Context,
        call: &Call,
        reverse: Option<Value>,
        restore: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        if call.phase == Phase::Preview {
            return Ok(self.preview);
        }
        let id = save(ctx, call, &self.preview, self.previous.as_ref(), reverse)?;
        restore()?;
        match self.previous {
            Some(p) => p.bind(ctx.data_dir())?,
            None => Provider::unbind(ctx.data_dir())?,
        }
        self.preview["backup_id"] = json!(id);
        self.preview["status"] = json!("verified");
        Ok(self.preview)
    }
}
