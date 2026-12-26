use agentdrome_native_spec::{Api, Route};
use agentdrome_platform::files::{atomic_json, read_owned};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};
use url::Url;

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) provider_id: String,
    pub(crate) revision: u64,
}

impl Binding {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            uuid::Uuid::parse_str(&self.provider_id).is_ok() && self.revision > 0,
            "供应商选择引用无效"
        );
        Ok(())
    }

    pub(crate) fn read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("active.json");
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(_) => (),
        }
        let binding: Self =
            serde_json::from_slice(&read_owned(&path, 4096)?).context("供应商选择记录无效")?;
        ensure!(
            !binding.provider_id.is_empty() && !binding.provider_id.contains(char::is_control),
            "供应商选择记录无效"
        );
        Ok(Some(binding))
    }
}

/// Only public metadata crosses this boundary. Native clients request any key at use time.
#[derive(Deserialize)]
pub struct Provider {
    pub id: String,
    pub app: String,
    pub account_id: String,
    pub name: String,
    pub protocol: String,
    pub model: String,
    pub base_url: String,
    pub revision: u64,
}

impl Provider {
    pub(crate) fn lookup(ctx: &mut Context, app: &str, id: &str) -> Result<Self> {
        let metadata = ctx.call("provider.get", json!({"id":id}))?;
        let provider: Self = serde_json::from_value(metadata)?;
        ensure!(
            provider.id == id && provider.app == app,
            "provider identity mismatch"
        );
        if provider.protocol == "native" {
            agentdrome_platform::launch::validate_provider_model(&provider.model)?;
        }
        ensure!(
            !provider.model.trim().is_empty() && !provider.model.chars().any(char::is_control),
            "invalid provider model"
        );
        match crate::spec(app)?.route(&provider.protocol) {
            Some(Route::Native) => {
                ensure!(provider.base_url.is_empty(), "原生账号不能覆盖官方服务地址")
            }
            Some(Route::Direct(_)) => Self::validate_endpoint(&provider.base_url)?,
            Some(Route::ProxyOnly) => anyhow::bail!("此协议仅支持本机代理"),
            None => anyhow::bail!("此应用不支持所选协议"),
        }
        Ok(provider)
    }

    pub fn validate_endpoint(value: &str) -> Result<()> {
        let url = Url::parse(value)?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        ensure!(
            (url.scheme() == "https" || loopback && url.scheme() == "http")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && value.len() <= 2048
                && !value.chars().any(char::is_control),
            "invalid provider URL"
        );
        Ok(())
    }

    pub fn read(ctx: &mut Context, call: &Call) -> Result<Self> {
        ensure!(
            call.instance == "default",
            "provider activation requires the default instance"
        );
        let id = call.input["provider_id"]
            .as_str()
            .context("missing provider_id")?;
        let provider = Self::lookup(ctx, &call.app, id)?;
        if matches!(call.phase, Phase::Apply) {
            let expected = call.preview.as_ref().context("missing provider preview")?;
            ensure!(
                expected["provider_id"] == id && expected["revision"] == provider.revision,
                "provider changed, preview again"
            );
        }
        Ok(provider)
    }

    pub fn bind(&self, dir: &Path) -> Result<()> {
        let dir = crate::managed::state(dir)?;
        let binding = Binding {
            provider_id: self.id.clone(),
            revision: self.revision,
        };
        atomic_json(&dir.join("active.json"), &binding)?;
        ensure!(Binding::read(&dir)? == Some(binding), "供应商选择已改变");
        Ok(())
    }

    pub fn unbind(dir: &Path) -> Result<()> {
        let dir = crate::managed::state(dir)?;
        match fs::remove_file(dir.join("active.json")) {
            Ok(()) => fs::File::open(dir)?.sync_all()?,
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    /// Compare the local pointer itself. The catalog entry may already have
    /// been revoked or deleted, and clearing it never needs its credentials.
    pub fn deactivate(ctx: &Context, call: &Call) -> Result<Value> {
        ensure!(
            call.instance == "default",
            "仅 default 实例支持清除受管 CLI 选择"
        );
        let binding = Binding::read(&crate::managed::state(ctx.data_dir())?)?;
        let mut plan = json!({"app":call.app,"scope":"managed_cli","status":"preview"});
        let action = if let Some(previous) = &binding {
            plan["provider_id"] = json!(previous.provider_id);
            plan["revision"] = json!(previous.revision);
            "仅清除上面的受管选择。下次不指定账号启动时将使用客户端默认配置，可能切换账号。"
        } else {
            "当前没有受管 CLI 选择，无需更改。"
        };
        let preserved = match crate::spec(&call.app)?.direct {
            Some(Api::ResponsesHelper) => {
                "保留账号、密钥和独立目录。客户端服务的默认模型和路由保持不变。"
            }
            Some(Api::GeminiEnvironment) => {
                "保留账号、密钥和独立目录。桌面和 SSH Hub 登录保持不变。"
            }
            None => "保留账号和独立目录中的登录信息。",
        };
        plan["message"] = json!(format!("{action}{preserved}"));
        crate::selection::describe(ctx, &mut plan, None)?;
        if call.phase == Phase::Preview {
            return Ok(plan);
        }
        ensure!(
            call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan),
            "受管 CLI 选择已改变，请重新预览"
        );
        if binding.is_some() {
            let backup = crate::selection::save(ctx, call, &plan, None, None)?;
            Self::unbind(ctx.data_dir())?;
            plan["backup_id"] = json!(backup);
        }
        plan["status"] = json!("verified");
        plan["changed"] = json!(binding.is_some());
        plan["command"] = json!(format!("agentdrome launch {}", call.app));
        Ok(plan)
    }

    /// Revalidate a persisted reference before local launch. Do not silently fall
    /// back to the user's default credentials if a binding was revoked.
    pub fn active(ctx: &mut Context, app: &str) -> Result<Option<Self>> {
        let Some(binding) = Binding::read(&crate::managed::state(ctx.data_dir())?)? else {
            return Ok(None);
        };
        let provider = Self::lookup(ctx, app, &binding.provider_id)?;
        ensure!(
            binding.revision == provider.revision,
            "供应商已更新，请重新启用"
        );
        Ok(Some(provider))
    }

    pub fn summary(&self, scope: &str, status: &str) -> Value {
        json!({"app":self.app,"scope":scope,"status":status,
            "provider_id":self.id,"model":self.model,"revision":self.revision})
    }
}
