//! Use the official writable user layer. Back up only the three touched
//! fields. A rollback re-reads the live version, checks the post-image, and
//! leaves unrelated edits (MCP, project settings, comments) to the client.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Settings {
    model: Value,
    model_provider: Value,
    definition: Value,
}

impl Settings {
    fn current(layer: &Value, alias: &str) -> Self {
        let config = &layer["config"];
        Self {
            model: config["model"].clone(),
            model_provider: config["model_provider"].clone(),
            definition: config["model_providers"][alias].clone(),
        }
    }
    fn edits(&self, alias: &str) -> Vec<Value> {
        vec![
            edit(&format!("model_providers.{alias}"), self.definition.clone()),
            edit("model_provider", self.model_provider.clone()),
            edit("model", self.model.clone()),
        ]
    }

    // Only our own generated auth helper can appear in a private backup or
    // be restored. Refuse to overwrite a manually customized definition.
    fn validate(&self, ctx: &Context, alias: &str) -> Result<()> {
        for field in [&self.model, &self.model_provider] {
            ensure!(
                field.is_null()
                    || field.as_str().is_some_and(|s| !s.is_empty()
                        && s.len() <= 256
                        && !s.chars().any(char::is_control)
                        && !s.starts_with("sk-")
                        && !s.contains("://")),
                "当前模型设置无法安全备份"
            );
        }
        let value = &self.definition;
        if value.is_null() {
            return Ok(());
        }
        let args = &value["auth"]["args"];
        let id = args[6].as_str().context("现有供应商定义不是受管配置")?;
        Provider::validate_endpoint(value["base_url"].as_str().context("缺少现有供应商地址")?)?;
        let revision = args[8]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .context("现有供应商修订无效")?;
        let digest = format!("{:x}", Sha256::digest(id.as_bytes()));
        let expected = json!({"name":value["name"],"wire_api":"responses","base_url":value["base_url"],
            "auth":{"command":ctx.host_path(),"cwd":ctx.home_dir(),
            "args":["--home",ctx.home_dir(),"credential","--app","codex","--provider",id,"--revision",revision.to_string()]}});
        ensure!(
            value == &expected
                && value["name"].as_str().is_some_and(|name| !name.is_empty()
                    && name.len() <= 256
                    && !name.chars().any(char::is_control)
                    && !name.starts_with("sk-")
                    && !name.to_ascii_lowercase().contains("bearer "))
                && format!("agentdrome_{}", &digest[..20]) == alias,
            "现有供应商定义包含手动设置，已保留原值"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    file: Value,
    alias: String,
    before: Settings,
    after: Settings,
}

impl Patch {
    pub(super) fn capture(ctx: &Context, plan: &Plan) -> Result<Self> {
        let before = Settings::current(&plan.layer, &plan.alias);
        let after = Settings {
            model: plan.edits[2]["value"].clone(),
            model_provider: plan.edits[1]["value"].clone(),
            definition: plan.edits[0]["value"].clone(),
        };
        before.validate(ctx, &plan.alias)?;
        after.validate(ctx, &plan.alias)?;
        Ok(Self {
            file: plan.layer["name"]["file"].clone(),
            alias: plan.alias.clone(),
            before,
            after,
        })
    }

    pub(super) fn diff(&self) -> Value {
        json!({"model":{"before":self.before.model,"after":self.after.model},
            "model_provider":{"before":self.before.model_provider,"after":self.after.model_provider},
            "definition":{"alias":self.alias,"before":!self.before.definition.is_null(),
                "after":!self.after.definition.is_null(),"changed":self.before.definition!=self.after.definition}})
    }
}

fn checked_patch(ctx: &Context, value: Value) -> Result<Patch> {
    let patch: Patch = serde_json::from_value(value).context("受管路由备份无效")?;
    ensure!(
        patch
            .file
            .as_str()
            .is_some_and(|p| Path::new(p).is_absolute() && !p.contains(char::is_control))
            && patch
                .alias
                .strip_prefix("agentdrome_")
                .is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "无效受管配置"
    );
    patch.before.validate(ctx, &patch.alias)?;
    patch.after.validate(ctx, &patch.alias)?;
    Ok(patch)
}

pub fn validate_patch(ctx: &Context, value: &Value) -> Result<()> {
    checked_patch(ctx, value.clone()).map(drop)
}

pub fn rollback(ctx: &mut Context, call: &Call) -> Result<Value> {
    let mut rollback = selection::Rollback::load(ctx, call)?;
    if let Some(p) = &rollback.previous {
        Native::for_provider(ctx, p)?;
    }
    let Some(value) = rollback.details.take() else {
        return rollback.finish(ctx, call, None, || Ok(()));
    };
    let mut patch = checked_patch(ctx, value)?;
    let (mut client, _) = Daemon::installed().connect()?;
    let edits = patch.before.edits(&patch.alias);
    let layer = Plan::writable_layer(&mut client, &edits)?;
    ensure!(
        layer["name"]["file"] == patch.file
            && Settings::current(&layer, &patch.alias) == patch.after,
        "Codex 目标配置已改变，不能覆盖后续变更"
    );
    // A previously selected generated route must still refer to the exact
    // approved catalog revision. Never revive a stale auth command.
    if let Some(alias) = patch
        .before
        .model_provider
        .as_str()
        .filter(|s| s.starts_with("agentdrome_"))
    {
        let selected = if alias == patch.alias {
            &patch.before.definition
        } else {
            &layer["config"]["model_providers"][alias]
        };
        Settings {
            model: Value::Null,
            model_provider: Value::Null,
            definition: selected.clone(),
        }
        .validate(ctx, alias)?;
        let args = &selected["auth"]["args"];
        let p = ctx.call("provider.get", json!({"id":args[6]}))?;
        ensure!(
            p["id"] == args[6]
                && p["revision"].as_u64().map(|v| v.to_string()).as_deref() == args[8].as_str(),
            "原供应商已更新，请重新启用"
        );
    }
    let plan = Plan {
        alias: patch.alias.clone(),
        edits,
        layer,
    };
    std::mem::swap(&mut patch.before, &mut patch.after);
    rollback.preview["config_revision"] = plan.layer["version"].clone();
    rollback.preview["changes"] = patch.diff();
    rollback.finish(ctx, call, Some(json!(patch)), || plan.apply(&mut client))
}
