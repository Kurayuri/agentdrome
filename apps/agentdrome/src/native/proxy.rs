//! Run one local child with a loopback credential. External commands and
//! arguments never become part of a host RPC, audit entry, or profile.
use super::{Client, OsString, Path, Result};
#[cfg(target_os = "linux")]
use super::{Command, LaunchPlan, Value, ensure, json};
#[cfg(target_os = "linux")]
use anyhow::Context;
#[cfg(target_os = "linux")]
use serde::Deserialize;

// Never request even a temporary credential on a host with no private state
// backend. Keep this check at the bridge as well as at CLI dispatch.
#[cfg(not(target_os = "linux"))]
pub async fn run(
    _: &Client,
    _: &Path,
    _: &str,
    _: Option<String>,
    _: Option<OsString>,
    _: Vec<OsString>,
) -> Result<()> {
    anyhow::bail!("unsupported_platform: 本机代理启动当前仅支持 Linux")
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    app: String,
    protocol: String,
    model: String,
    base_url: String,
    api_key: String,
    provider_id: uuid::Uuid,
    revision: u64,
}

#[cfg(target_os = "linux")]
impl Grant {
    fn apply(&self, command: &mut Command) -> Result<()> {
        for key in [
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_ORG_ID",
            "OPENAI_PROJECT_ID",
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "GEMINI_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "GOOGLE_API_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_GENAI_USE_ENTERPRISE",
            "GEMINI_MODEL",
            "AGENTDROME_VAULT_KEY_FILE",
        ] {
            command.env_remove(key);
        }
        command
            .env("AGENTDROME_PROXY_URL", &self.base_url)
            .env("AGENTDROME_PROXY_KEY", &self.api_key)
            .env("AGENTDROME_PROXY_MODEL", &self.model);
        for name in ["NO_PROXY", "no_proxy"] {
            let mut values = std::env::var_os(name).unwrap_or_default();
            if !values.is_empty() {
                values.push(",");
            }
            values.push("127.0.0.1");
            command.env(name, values);
        }
        let (key, base) = match self.protocol.as_str() {
            "responses" | "chat" => ("OPENAI_API_KEY", "OPENAI_BASE_URL"),
            "anthropic" => ("ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"),
            "gemini" => ("GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL"),
            _ => anyhow::bail!("不支持的本机代理协议"),
        };
        command.env(key, &self.api_key).env(base, &self.base_url);
        Ok(())
    }

    fn profile(&self, cmd: &mut Command, dir: &Path) -> Result<()> {
        use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
        let profiles = dir.join("proxy-profiles");
        let home = profiles.join(format!(
            "{}-{}-{}",
            self.app, self.provider_id, self.revision
        ));
        ensure_private_dir(&profiles)?;
        ensure_private_dir(&home)?;
        match (self.app.as_str(), self.protocol.as_str()) {
            ("codex", "responses") => {
                // Use flags on this child only. Its credential is read from
                // the environment, never from a TOML file or command line.
                cmd.env("CODEX_HOME", &home)
                    .args(["-c","model_provider=\"agentdrome_proxy\""])
                    .arg("-c").arg(format!(
                        "model_providers.agentdrome_proxy={{name=\"Agentdrome\",wire_api=\"responses\",base_url=\"{}\",env_key=\"AGENTDROME_PROXY_KEY\",request_max_retries=0,stream_max_retries=0}}",
                        self.base_url))
                    .arg("--model").arg(&self.model);
            }
            ("agy", "gemini") => {
                let root = home.join(".gemini");
                let cli = root.join("antigravity-cli");
                ensure_private_dir(&root)?;
                ensure_private_dir(&cli)?;
                let path = cli.join("settings.json");
                let settings = json!({"modelProvider":"gemini","model":self.model});
                if !path.try_exists()? {
                    atomic_json(&path, &settings)?;
                }
                let current: Value = serde_json::from_slice(&read_owned(&path, 1024 * 1024)?)?;
                ensure!(
                    current["modelProvider"] == "gemini" && current["model"] == self.model,
                    "独立代理配置已改变，请先核对"
                );
                cmd.env("HOME", &home)
                    .env("XDG_CONFIG_HOME", home.join(".config"))
                    .env("XDG_DATA_HOME", home.join(".local/share"))
                    .env("XDG_STATE_HOME", home.join(".local/state"))
                    .env("XDG_CACHE_HOME", home.join(".cache"))
                    .env_remove("GEMINI_CLI_HOME")
                    .env("GEMINI_MODEL", &self.model);
            }
            _ => anyhow::bail!("当前代理协议不支持原生客户端"),
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub async fn run(
    client: &Client,
    dir: &Path,
    app: &str,
    caller: Option<String>,
    external: Option<OsString>,
    args: Vec<OsString>,
) -> Result<()> {
    let Client::Running(endpoint) = client else {
        anyhow::bail!("本机代理需要常驻服务，请先运行 agentdrome serve");
    };
    ensure!(matches!(app, "codex" | "agy"), "请选择 codex 或 agy");
    let native = external.is_none();
    let mut params = json!({"app":app,"native":native});
    if let Some(caller) = caller {
        params["caller"] = json!(caller);
    }
    let answer = client.rpc("proxy.lease", params).await?;
    let (mut command, info) = if let Some(binary) = external {
        (Command::new(binary), answer)
    } else {
        let plan: LaunchPlan = serde_json::from_value(answer).context("无效的代理启动信息")?;
        ensure!(plan.binary.is_absolute(), "客户端需要绝对路径");
        (Command::new(plan.binary), plan.profile)
    };
    let grant: Grant = serde_json::from_value(info).context("无效的代理授权")?;
    let suffix = if matches!(grant.protocol.as_str(), "responses" | "chat") {
        "/v1"
    } else {
        ""
    };
    ensure!(
        grant.app == app
            && grant.api_key.starts_with("adp-")
            && grant.base_url == format!("http://127.0.0.1:{}/proxy/{app}{suffix}", endpoint.port),
        "本机代理地址或会话不匹配"
    );
    grant.apply(&mut command)?;
    if native {
        grant.profile(&mut command, dir)?;
    }
    command.args(args);
    use std::os::unix::process::CommandExt;
    Err(command.exec().into())
}
