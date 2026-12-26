//! Local, opt-in interactive launch presets. These share the selected account's
//! official client home. They never mutate active.json, a login, or a running
//! process. Only the adapter can turn one into a private launch specification.
mod check;
pub use check::batch;

use crate::{profile::Native, shared_keyring, spec, transcripts};
use agentdrome_native_spec::OptionKind;
use agentdrome_platform::{
    files::{atomic_json, read_owned},
    launch::{Project, Settings},
};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) const INDEX: &str = "instances.json";
const MAX_INSTANCES: usize = 256;

pub fn edit_schema(app: &str) -> Value {
    let options = spec(app).map_or(&[][..], |s| s.options);
    let hint = if options.is_empty() {
        "此应用不支持预设启动参数。".to_owned()
    } else {
        let flags = options
            .iter()
            .map(|option| match option {
                OptionKind::ReadOnlySandbox => "--sandbox read-only",
                _ => option.flag(),
            })
            .collect::<Vec<_>>();
        let example = if options.contains(&OptionKind::ReadOnlySandbox) {
            "--sandbox, read-only"
        } else if options.contains(&OptionKind::Effort) {
            "--effort, high"
        } else {
            "--model, example"
        };
        format!(
            "每项一个参数或值。支持 {}。示例：{example}",
            flags.join("，")
        )
    };
    json!({"type":"object","additionalProperties":false,"required":["name","account_id"],
    "properties":{
        "id":{"type":"string","minLength":1},
        "name":{"type":"string","minLength":1,"maxLength":128},
        "account_id":{"type":"string","minLength":1,"description":"仅本机原生账号"},
        "project":{"type":"string","minLength":1,"maxLength":4096,
            "description":"已有项目的绝对路径。留空时使用启动终端的当前目录。"},
        "args":{"type":"array","maxItems":8,"description":hint,"items":{"type":"string","minLength":1,"maxLength":160}}
    }})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: Option<Uuid>,
    account_id: Uuid,
    name: String,
    project: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Instance {
    id: Uuid,
    name: String,
    revision: u64,
    account_id: Uuid,
    settings: Settings,
}

impl Instance {
    pub(crate) fn validate_reference(
        &self,
        ctx: &Context,
        app: &str,
        accounts: &[Value],
    ) -> Result<()> {
        let id = self.account_id.to_string();
        let metadata = accounts
            .iter()
            .find(|a| a["id"] == id)
            .context("受管实例缺少本机账号")?;
        Native::from_metadata(ctx, app, &id, metadata)?;
        self.settings.validate(app)?;
        ensure!(
            !self.name.trim().is_empty()
                && self.name.chars().count() <= 128
                && !self.name.chars().any(char::is_control),
            "受管实例名称无效"
        );
        Ok(())
    }

    fn public(&self) -> Value {
        json!({"id":self.id,"name":self.name,"account_id":self.account_id,"revision":self.revision,
            "project":self.settings.project.as_ref().map(|p|&p.path),"args":self.settings.args})
    }
    fn command(&self, app: &str) -> String {
        format!("agentdrome launch {app} --instance {}", self.id)
    }
}

pub(crate) fn read(path: &Path) -> Result<Vec<Instance>> {
    if !path.try_exists()? {
        ensure!(!path.is_symlink(), "实例配置不可使用符号链接");
        return Ok(Vec::new());
    }
    let instances: Vec<Instance> = serde_json::from_slice(&read_owned(path, 4 * 1024 * 1024)?)
        .context("无法读取本机实例配置，已保留原文件")?;
    let mut ids = HashSet::new();
    ensure!(
        instances.len() <= MAX_INSTANCES
            && instances.iter().all(|i| i.revision > 0 && ids.insert(i.id)),
        "本机实例配置无效，已保留原文件"
    );
    Ok(instances)
}

fn list(ctx: &mut Context, call: &Call, instances: Vec<Instance>) -> Result<Value> {
    let metadata = ctx.call("account.list", json!({})).ok();
    let available = metadata.as_ref().and_then(|v| v["accounts"].as_array());
    let rows: Vec<_> = instances
        .iter()
        .map(|i| {
            let mut row = i.public();
            let status = if i.settings.validate(&call.app).is_err() {
                "invalid_settings"
            } else if let Some(accounts) = available {
                if accounts.iter().any(|a| {
                    a["id"] == i.account_id.to_string()
                        && a["app"] == call.app
                        && a["kind"] == "native"
                        && a["custody"] == "local"
                }) {
                    "configured"
                } else {
                    "binding_missing"
                }
            } else {
                "unavailable"
            };
            row["status"] = json!(status);
            row["command"] = json!(i.command(&call.app));
            row
        })
        .collect();
    Ok(
        json!({"instances":rows,"app":call.app,"scope":"managed_cli","limit":MAX_INSTANCES,
        "system_keyring_may_be_shared":shared_keyring(&call.app)}),
    )
}

fn launch(ctx: &mut Context, call: &Call, instances: &[Instance]) -> Result<Value> {
    ensure!(
        call.input.get("account_id").is_none(),
        "不能同时指定实例与账号"
    );
    let id: Uuid =
        serde_json::from_value(call.input["instance_id"].clone()).context("无效实例 ID")?;
    ensure!(
        !id.is_nil() && call.input["instance_id"] == id.to_string(),
        "无效实例 ID"
    );
    let selected = instances
        .iter()
        .find(|i| i.id == id)
        .context("找不到指定的受管 CLI 实例")?;
    selected.settings.validate(&call.app)?;
    ensure!(!selected.account_id.is_nil(), "无效实例账号");
    let profile = Native::lookup(ctx, &call.app, &selected.account_id.to_string())?;
    let mut spec = transcripts::named(ctx, &call.app, &profile, selected.id)?;
    spec["settings"] = json!(selected.settings);
    Ok(spec)
}

fn effects(call: &Call) -> Value {
    let shared = shared_keyring(&call.app);
    json!({"app":call.app,"scope":"managed_cli","changes_default_login":false,
    "changes_new_threads":false,"changes_desktop":false,"interrupts_tasks":false,
    "system_keyring_may_be_shared":shared,
    "message":if shared {
        "仅显式指定实例的下一次 CLI 启动使用此配置。同一账号共用配置目录，系统钥匙串可能被不同账号共享，请在客户端核实登录。"
    } else {
        "仅显式指定实例的下一次 CLI 启动使用此配置。同一账号共用配置目录。默认登录、新线程路由与当前桌面均保持原状。"
    }})
}

/// Called before processing account_id, which has different semantics on a
/// launch request and a configuration write.
pub fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    local(call)?;
    let path = crate::managed::state(ctx.data_dir())?.join(INDEX);
    let mut instances = read(&path)?;
    let mut plan = effects(call);
    let mut saved = None;
    match call.capability.as_str() {
        "instance.list" => return list(ctx, call, instances),
        "runtime.launch" => return launch(ctx, call, &instances),
        "instance.remove" => {
            let id: Uuid = serde_json::from_value(call.input["id"].clone())?;
            let index = instances
                .iter()
                .position(|p| p.id == id)
                .context("实例不存在")?;
            plan["remove"] = instances.remove(index).public();
            plan["message"] =
                json!("仅删除该条启动配置。保留账号、登录、项目、会话和其它启动选择。");
        }
        "instance.save" => {
            let edit: Edit =
                serde_json::from_value(call.input.clone()).context("请检查实例参数")?;
            let name = edit.name.trim();
            ensure!(
                !name.is_empty()
                    && name.chars().count() <= 128
                    && !name.chars().any(char::is_control),
                "实例名称无效"
            );
            let account = ctx.call("account.get", json!({"id":edit.account_id}))?;
            Native::from_metadata(ctx, &call.app, &edit.account_id.to_string(), &account)?;
            let settings = Settings {
                project: edit.project.map(Project::inspect).transpose()?,
                args: edit.args,
            };
            settings.validate(&call.app)?;
            let previous = edit
                .id
                .map(|id| {
                    instances
                        .iter()
                        .position(|p| p.id == id)
                        .context("实例不存在")
                })
                .transpose()?;
            ensure!(
                previous.is_some() || instances.len() < MAX_INSTANCES,
                "受管 CLI 实例已达到上限"
            );
            let old = previous.map(|i| &instances[i]);
            let mut next = Instance {
                id: edit.id.unwrap_or_default(),
                name: name.into(),
                revision: old
                    .map_or(Some(1), |p| p.revision.checked_add(1))
                    .context("实例版本已达上限")?,
                account_id: edit.account_id,
                settings,
            };
            plan["account_revision"] = account["revision"].clone();
            plan["account_name"] = account["name"].clone();
            plan["previous"] = old.map_or(Value::Null, Instance::public);
            plan["next"] = next.public();
            plan["next"]["id"] = json!(edit.id);
            if let Some(project) = &next.settings.project {
                plan["project_revision"] = json!(format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(project)?)
                ));
            }
            let index = if let Some(index) = previous {
                instances[index] = next;
                index
            } else {
                next.id = Uuid::new_v4();
                instances.push(next);
                instances.len() - 1
            };
            saved = Some(index);
        }
        _ => anyhow::bail!("未知实例操作"),
    }
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan),
        "实例、账号或项目已改变，请重新预览"
    );
    atomic_json(&path, &instances)?;
    ensure!(read(&path)? == instances, "实例配置回读不一致");
    if let Some(index) = saved {
        let instance = &instances[index];
        plan["instance"] = instance.public();
        plan["command"] = json!(instance.command(&call.app));
    } else {
        plan["removed"] = plan["remove"]["id"].clone();
    }
    plan["status"] = json!("verified");
    Ok(plan)
}

fn local(call: &Call) -> Result<()> {
    spec(&call.app)?;
    ensure!(
        call.instance == "default" && !call.node.is_empty() && call.node == call.local_node,
        "请在本机应用的默认实例操作"
    );
    Ok(())
}
