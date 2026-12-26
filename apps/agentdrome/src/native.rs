//! Terminal bridge for the native CLIs. Never pass a key in argv, profiles or
//! logs. Managed homes are explicitly selected by the product plugin.
pub(crate) mod proxy;
#[cfg(target_os = "linux")]
pub(crate) mod resume;
use crate::client::Client;
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::private_dir;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
};

/// The plugin chooses a profile, never an executable. The local host resolves
/// the same binary and default home that it supplied to the adapter, even if
/// the invoking terminal has a different environment from the running service.
#[derive(Serialize, Deserialize)]
struct LaunchPlan {
    binary: PathBuf,
    default_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
    profile: Value,
}

#[cfg(target_os = "linux")]
pub fn launch_plan(app: &str, profile: Value) -> Outcome<Value> {
    let (binary, override_home, home) = match app {
        "codex" => (
            "AGENTDROME_CODEX_BIN",
            "AGENTDROME_CODEX_HOME",
            "CODEX_HOME",
        ),
        "agy" => (
            "AGENTDROME_AGY_BIN",
            "AGENTDROME_AGY_HOME",
            "GEMINI_CLI_HOME",
        ),
        _ => return Err(crate::host::invalid()),
    };
    let binary = agentdrome_platform::command::configured(app, binary).ok_or_else(|| {
        Fault::new(
            "unavailable",
            format!("找不到 {app}，请检查宿主的 {binary} 和 PATH"),
        )
    })?;
    let default_home = std::env::var_os(override_home)
        .or_else(|| std::env::var_os(home))
        .map(PathBuf::from);
    serde_json::to_value(LaunchPlan {
        binary,
        default_home,
        user_home: std::env::var_os("HOME").map(PathBuf::from),
        profile,
    })
    .map_err(|_| Fault::new("invalid_path", "原生客户端路径须使用 UTF-8"))
}

#[cfg(not(target_os = "linux"))]
pub fn launch_plan(_: &str, _: Value) -> Outcome<Value> {
    Err(Fault::new("unavailable", "仅 Linux 支持启动原生客户端"))
}

/// Only decorate user-facing guidance, leaving stored approval plans intact.
/// A remote console must not learn the target's private filesystem paths.
pub fn format_commands(result: &mut Value, home: Option<&Path>) {
    if let Some(rows) = result.get_mut("instances").and_then(Value::as_array_mut) {
        for instance in rows {
            if instance.is_object() {
                format_instance_command(instance, home);
            }
        }
    }
    format_instance_command(result, home);
}

fn format_instance_command(result: &mut Value, home: Option<&Path>) {
    for field in ["command", "login"] {
        let Some(args) = result[field]
            .as_str()
            .and_then(|s| s.strip_prefix("agentdrome launch "))
        else {
            continue;
        };
        let home = match home
            .and_then(Path::to_str)
            .filter(|s| !s.contains(char::is_control))
        {
            Some(path) => format!("'{}'", path.replace('\'', "'\\''")),
            None => r#""${AGENTDROME_HOME:?请在目标终端设置 AGENTDROME_HOME}""#.into(),
        };
        result[field] = json!(format!("agentdrome --home {home} launch {args}"));
    }
}

pub async fn credential(client: &Client, app: &str, provider: &str, revision: u64) -> Result<()> {
    ensure!(
        app == "codex" && !io::stdout().is_terminal(),
        "only available to a local Codex credential helper"
    );
    let response = client
        .rpc(
            "credential",
            json!({"app":app,"id":provider,"revision":revision}),
        )
        .await?;
    let key = response["api_key"]
        .as_str()
        .context("provider is not ready")?;
    io::stdout().lock().write_all(key.as_bytes())?;
    Ok(())
}
pub async fn launch(
    client: Client,
    app: &str,
    account: Option<String>,
    instance: Option<uuid::Uuid>,
    args: Vec<OsString>,
) -> Result<()> {
    ensure!(matches!(app, "codex" | "agy"), "expected codex or agy");
    let direct = matches!(&client, Client::Direct(_));
    let response = client
        .rpc(
            "launch",
            json!({"app":app,"account_id":account,"instance_id":instance}),
        )
        .await?;
    drop(client); // release a one-shot host lock before Codex calls its helper
    let LaunchPlan {
        binary,
        default_home,
        user_home,
        profile: spec,
    } = serde_json::from_value(response).context("无效的启动信息，请检查本机服务版本")?;
    ensure!(binary.is_absolute(), "expected absolute executable path");
    let mut command = Command::new(binary);
    ensure!(
        spec["instance_id"] == json!(instance),
        "启动配置不匹配，请核对本机服务与插件版本"
    );
    if instance.is_some() {
        ensure!(
            account.is_none() && args.is_empty() && spec["mode"] == "account",
            "使用受管实例时不可另外指定账号或启动参数"
        );
        #[cfg(target_os = "linux")]
        {
            let settings: agentdrome_platform::launch::Settings =
                serde_json::from_value(spec["settings"].clone()).context("实例配置无效")?;
            settings.validate(app)?;
            if let Some(project) = settings.project {
                command.current_dir(project.path);
            }
            command.args(settings.args);
        }
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("该平台未启用受管实例");
    }
    // Only a standalone Codex default profile can need this path to run its
    // credential helper. A running service already owns its vault settings.
    if !(direct && app == "codex" && spec["mode"] == "default") {
        command.env_remove("AGENTDROME_VAULT_KEY_FILE");
    }
    if spec["mode"] == "default" {
        let home_key = if app == "codex" {
            "CODEX_HOME"
        } else {
            "GEMINI_CLI_HOME"
        };
        if let Some(home) = default_home {
            ensure!(home.is_absolute(), "宿主默认配置目录必须是绝对路径");
            command.env(home_key, home);
        } else {
            ensure!(
                user_home == std::env::var_os("HOME").map(PathBuf::from),
                "终端与本机服务的 HOME 不同，请为服务指定原生客户端配置目录"
            );
            command.env_remove(home_key);
        }
    } else {
        ensure!(
            spec["mode"] == "account" || app == "agy" && spec["mode"] == "provider",
            "invalid profile mode"
        );
        let home = Path::new(spec["home"].as_str().context("invalid profile")?);
        ensure!(home.is_absolute(), "profile path must be absolute");
        private_dir(home)?;
        match app {
            "codex" => {
                command.env("CODEX_HOME", home);
                for key in [
                    "OPENAI_API_KEY",
                    "CODEX_API_KEY",
                    "OPENAI_BASE_URL",
                    "CODEX_ACCESS_TOKEN",
                    "OPENAI_ORG_ID",
                    "OPENAI_PROJECT_ID",
                ] {
                    command.env_remove(key);
                }
            }
            "agy" => {
                command
                    .env("HOME", home)
                    .env("XDG_CONFIG_HOME", home.join(".config"))
                    .env("XDG_DATA_HOME", home.join(".local/share"))
                    .env("XDG_STATE_HOME", home.join(".local/state"))
                    .env("XDG_CACHE_HOME", home.join(".cache"));
                for key in [
                    "GEMINI_API_KEY",
                    "GOOGLE_GEMINI_BASE_URL",
                    "GEMINI_CLI_HOME",
                    "GOOGLE_API_KEY",
                    "GEMINI_MODEL",
                    "GOOGLE_APPLICATION_CREDENTIALS",
                    "GOOGLE_GENAI_USE_VERTEXAI",
                    "GOOGLE_GENAI_USE_ENTERPRISE",
                ] {
                    command.env_remove(key);
                }
                if spec["mode"] == "provider" {
                    let provider = &spec["provider"];
                    ensure!(provider["protocol"] == "gemini", "wrong provider protocol");
                    command
                        .env(
                            "GEMINI_API_KEY",
                            provider["api_key"]
                                .as_str()
                                .context("missing Gemini API key")?,
                        )
                        .env(
                            "GOOGLE_GEMINI_BASE_URL",
                            provider["base_url"]
                                .as_str()
                                .context("missing Gemini endpoint")?,
                        );
                } else {
                    eprintln!(
                        "AGY uses an isolated home; the system keyring may still be shared. Verify the active account."
                    );
                }
            }
            _ => unreachable!(),
        }
        if instance.is_none()
            && args.is_empty()
            && let Some(model) = spec["model"].as_str()
        {
            command.arg("--model").arg(model);
        }
    }
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    #[cfg(not(unix))]
    {
        let status = command.status()?;
        ensure!(status.success(), "agent exited with {status}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_guidance_requires_the_target_home() {
        let mut guidance = json!({
            "command": "agentdrome launch codex",
            "login": "agentdrome launch codex --account demo -- login",
        });
        format_commands(&mut guidance, None);
        let command = guidance["command"].as_str().unwrap();
        assert!(command.starts_with("agentdrome --home \"${AGENTDROME_HOME:?"));
        assert!(command.ends_with("}\" launch codex"));
        assert_eq!(
            guidance["login"],
            format!("{command} --account demo -- login")
        );
    }

    #[test]
    fn native_commands_and_arbitrary_results_are_unchanged() {
        for mut value in [json!({"command":"codex login"}), json!(42), json!([])] {
            let original = value.clone();
            format_commands(&mut value, Some(Path::new("/tmp/private")));
            assert_eq!(value, original);
        }
    }
}
