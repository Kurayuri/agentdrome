//! Validate the same selection on both sides of the local terminal bridge.
//! Only the host may add a resolved credential, and only after checking the
//! requested account, instance, application and derived directory.
use super::LaunchPlan;
use agentdrome_native_spec::{Adapter, Api, Identity, Profile};
use agentdrome_platform::{
    files::ensure_private_dir,
    launch::{Settings, account_dir, provider_dir, validate_provider_model},
};
use anyhow::{Context, Result, ensure};
use rustix::process::geteuid;
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Selection {
    Default {},
    Account {
        account_id: String,
        home: PathBuf,
        instance_id: Option<Uuid>,
        settings: Option<Settings>,
        model: Option<String>,
    },
    Provider {
        provider_id: String,
        revision: u64,
        home: PathBuf,
    },
}

fn directory(path: &Path, allow_new: bool) -> Result<()> {
    let m = match path.symlink_metadata() {
        Err(e) if allow_new && e.kind() == ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    ensure!(
        m.is_dir()
            && m.uid() == geteuid().as_raw()
            && m.mode() & 0o077 == 0
            && path.canonicalize()? == path,
        "请检查受管目录位置、归属和访问权限"
    );
    Ok(())
}

impl Selection {
    pub(crate) fn parse(
        spec: &Adapter,
        dir: &Path,
        value: Value,
        account: Option<&str>,
        instance: Option<Uuid>,
    ) -> Result<Self> {
        ensure!(
            value.is_object()
                && value.get("settings").is_none_or(|s| s.is_null()
                    || (s.is_object()
                        && s.get("project")
                            .is_none_or(|p| p.is_null() || p.is_object()))),
            "实例设置须为对象"
        );
        let selected: Self = serde_json::from_value(value).context("不支持的启动描述")?;
        let root = dir.join("data").join(spec.owner);
        let (home, expected) = match &selected {
            Self::Default {} => {
                ensure!(account.is_none() && instance.is_none(), "不能改用默认登录");
                return Ok(selected);
            }
            Self::Account {
                account_id,
                home,
                instance_id,
                settings,
                model,
            } => {
                // Legacy IDs may be uppercase or compact. The account table
                // and the original profile hash both use their exact bytes.
                ensure!(Uuid::parse_str(account_id).is_ok(), "无效账号标识");
                ensure!(
                    instance_id == &instance
                        && instance.is_some() == settings.is_some()
                        && account
                            .is_none_or(|requested| requested == account_id && instance.is_none())
                        && !(instance.is_some() && model.is_some()),
                    "启动账号、实例或参数与所选目标不符"
                );
                if let Some(s) = settings {
                    s.validate(spec.app)?;
                }
                if let Some(m) = model {
                    validate_provider_model(m)?;
                }
                (home, account_dir(&root, account_id))
            }
            Self::Provider {
                provider_id,
                revision,
                home,
            } => {
                ensure!(
                    account.is_none()
                        && instance.is_none()
                        && *revision > 0
                        && Uuid::parse_str(provider_id).is_ok()
                        && spec.direct == Some(Api::GeminiEnvironment),
                    "不支持此供应商启动描述"
                );
                (home, provider_dir(&root, provider_id, *revision))
            }
        };
        ensure!(
            home.is_absolute() && home.as_os_str() == expected.as_os_str(),
            "受管目录与账号或供应商不匹配"
        );
        directory(&root, false)?;
        directory(home, matches!(selected, Self::Account { .. }))?;
        Ok(selected)
    }

    pub(super) fn from_host(
        spec: &Adapter,
        dir: &Path,
        plan: &LaunchPlan,
        account: Option<&str>,
        instance: Option<Uuid>,
    ) -> Result<Self> {
        let mut selection = plan.profile.clone();
        let provider = selection
            .as_object_mut()
            .context("启动描述不完整")?
            .remove("provider");
        let selected = Self::parse(spec, dir, selection, account, instance)?;
        if let Self::Provider {
            provider_id,
            revision,
            ..
        } = &selected
        {
            let p = provider.context("缺少供应商信息")?;
            ensure!(
                p["id"] == provider_id.as_str()
                    && p["revision"] == *revision
                    && p["app"] == spec.app
                    && p["protocol"] == Api::GeminiEnvironment.protocol()
                    && p["api_key"].as_str().is_some_and(|s| !s.is_empty())
                    && p["base_url"].as_str().is_some_and(|s| !s.is_empty()),
                "供应商或协议与本次选择不符"
            );
        } else {
            ensure!(provider.is_none(), "不接受额外的供应商配置");
        }
        Ok(selected)
    }

    pub(super) fn apply(
        &self,
        spec: &Adapter,
        command: &mut Command,
        plan: &LaunchPlan,
        direct: bool,
        args: &[OsString],
    ) -> Result<()> {
        // Only a standalone, command-authenticated default can need the
        // original vault location. A running service owns its own settings.
        if !(direct
            && spec.direct == Some(Api::ResponsesHelper)
            && matches!(self, Self::Default {}))
        {
            command.env_remove("AGENTDROME_VAULT_KEY_FILE");
        }
        match self {
            Self::Default {} => {
                // A native-only adapter has no reason to inherit API keys.
                // Existing dual-mode clients keep their default environment.
                if !spec.account("api_key", "local") {
                    for key in spec.remove {
                        command.env_remove(key);
                    }
                }
                if let Some(home) = &plan.default_home {
                    ensure!(home.is_absolute(), "宿主默认配置目录必须是绝对路径");
                    command.env(spec.home_env, home);
                } else {
                    ensure!(
                        plan.user_home == std::env::var_os("HOME").map(PathBuf::from),
                        "终端与本机服务的 HOME 不同，请为服务指定原生客户端配置目录"
                    );
                    command.env_remove(spec.home_env);
                }
            }
            Self::Account {
                home,
                settings,
                model,
                ..
            } => {
                if let Some(settings) = settings {
                    ensure!(args.is_empty(), "使用受管实例时不可另外指定启动参数");
                    if let Some(project) = &settings.project {
                        command.current_dir(&project.path);
                    }
                    command.args(&settings.args);
                } else if args.is_empty()
                    && let Some(model) = model
                {
                    command.arg("--model").arg(model);
                }
                ensure_private_dir(home)?;
                isolate(spec, command, home);
                if spec.identity == Identity::SharedKeyring {
                    eprintln!(
                        "AGY uses an isolated home; the system keyring may still be shared. Verify the active account."
                    );
                }
            }
            Self::Provider { home, .. } => {
                isolate(spec, command, home);
                let p = &plan.profile["provider"];
                let api = spec.direct.context("没有适用的供应商协议")?;
                let (key, base) = agentdrome_native_spec::proxy_env(api.protocol())
                    .context("协议没有客户端配置")?;
                command
                    .env(key, p["api_key"].as_str().context("缺少供应商凭据")?)
                    .env(base, p["base_url"].as_str().context("缺少供应商地址")?);
            }
        }
        Ok(())
    }
}

pub(super) fn isolate(spec: &Adapter, command: &mut Command, home: &Path) {
    for key in spec.remove {
        command.env_remove(key);
    }
    match spec.profile {
        Profile::Dedicated => {
            command.env(spec.home_env, home);
        }
        Profile::UserHome => {
            command
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"))
                .env("XDG_STATE_HOME", home.join(".local/state"))
                .env("XDG_CACHE_HOME", home.join(".cache"));
        }
    }
}

#[cfg(test)]
mod tests;
