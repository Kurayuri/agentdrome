//! Terminal bridge for the native CLIs. Never pass a key in argv, profiles or
//! logs. Applications describe selections, the host derives allowed homes.
#[cfg(target_os = "linux")]
mod admission;

#[cfg(not(target_os = "linux"))]
impl crate::host::App {
    pub(crate) async fn native(&self, _: &agentdrome_transport::Request) -> Outcome<Value> {
        Err(Fault::new("unavailable", "该平台未启用原生客户端"))
    }
}
#[cfg(target_os = "linux")]
pub(crate) mod profile;
pub(crate) mod proxy;
#[cfg(target_os = "linux")]
pub(crate) mod resume;
use crate::client::Client;
use agentdrome_contracts::{Fault, Outcome};
#[cfg(target_os = "linux")]
use agentdrome_native_spec::{Api, lookup};
use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::{Context, ensure};
#[cfg(target_os = "linux")]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path};
#[cfg(target_os = "linux")]
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::Command,
};

/// The plugin chooses a profile, never an executable. The local host resolves
/// the same binary and default home that it supplied to the adapter, even if
/// the invoking terminal has a different environment from the running service.
#[cfg(target_os = "linux")]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchPlan {
    binary: PathBuf,
    default_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
    profile: Value,
}

#[cfg(target_os = "linux")]
pub fn launch_plan(app: &str, profile: Value) -> Outcome<Value> {
    let spec = lookup(app).ok_or_else(crate::host::invalid)?;
    let configured = std::env::var_os(spec.binary_env).is_some();
    let binary = (spec.allow_path || configured)
        .then(|| agentdrome_platform::command::configured(spec.program, spec.binary_env))
        .flatten()
        .ok_or_else(|| {
            let hint = if spec.allow_path {
                " 和 PATH"
            } else {
                " 的绝对路径"
            };
            Fault::new(
                "unavailable",
                format!("找不到 {app}，请检查宿主的 {}{hint}", spec.binary_env),
            )
        })?;
    let default_home = std::env::var_os(spec.override_env)
        .or_else(|| std::env::var_os(spec.home_env))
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

#[cfg(not(target_os = "linux"))]
pub async fn credential(_: &Client, _: &str, _: &str, _: u64) -> Result<()> {
    anyhow::bail!("unsupported_platform: 原生凭据助手当前仅支持 Linux")
}

#[cfg(target_os = "linux")]
pub async fn credential(client: &Client, app: &str, provider: &str, revision: u64) -> Result<()> {
    ensure!(
        lookup(app).and_then(|spec| spec.direct) == Some(Api::ResponsesHelper)
            && !io::stdout().is_terminal(),
        "only available to an approved local credential helper"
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
#[cfg(target_os = "linux")]
pub async fn launch(
    client: Client,
    dir: &Path,
    app: &str,
    account: Option<String>,
    instance: Option<uuid::Uuid>,
    args: Vec<OsString>,
) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let spec = lookup(app).context("不支持的本机应用")?;
    let direct = matches!(&client, Client::Direct(_));
    let response = client
        .rpc(
            "launch",
            json!({"app":app,"account_id":account,"instance_id":instance}),
        )
        .await?;
    drop(client); // release a one-shot host lock before a child calls its helper
    let plan: LaunchPlan =
        serde_json::from_value(response).context("无效的启动信息，请检查本机服务版本")?;
    ensure!(
        plan.binary.is_absolute(),
        "expected absolute executable path"
    );
    let mut command = Command::new(&plan.binary);
    let selection = profile::Selection::from_host(
        spec,
        &dir.canonicalize()?,
        &plan,
        account.as_deref(),
        instance,
    )?;
    selection.apply(spec, &mut command, &plan, direct, &args)?;
    command.args(args);
    Err(command.exec().into())
}

#[cfg(not(target_os = "linux"))]
pub async fn launch(
    _: Client,
    _: &Path,
    _: &str,
    _: Option<String>,
    _: Option<uuid::Uuid>,
    _: Vec<OsString>,
) -> Result<()> {
    anyhow::bail!("unsupported_platform: 该平台未启用原生客户端启动")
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
