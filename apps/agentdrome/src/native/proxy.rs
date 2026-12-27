//! Run one local child with a loopback credential. External commands and
//! arguments never become part of a host RPC, audit entry, or profile.
use super::{Client, OsString, Path, Result};
#[cfg(target_os = "linux")]
use super::{Command, LaunchPlan, Value, ensure, json};
#[cfg(target_os = "linux")]
use agentdrome_native_spec::{Route, lookup};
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
        let (key, base) =
            agentdrome_native_spec::proxy_env(&self.protocol).context("不支持的本机代理协议")?;
        command.env(key, &self.api_key).env(base, &self.base_url);
        Ok(())
    }

    fn profile(&self, cmd: &mut Command, dir: &Path) -> Result<()> {
        use agentdrome_native_spec::Api;
        use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
        let spec = lookup(&self.app).context("不支持的本机应用")?;
        let Some(Route::Direct(api)) = spec.route(&self.protocol) else {
            anyhow::bail!("当前代理协议不支持原生客户端")
        };
        agentdrome_platform::launch::validate_model(&self.model)?;
        let profiles = dir.join("proxy-profiles");
        let home = profiles.join(format!(
            "{}-{}-{}",
            self.app, self.provider_id, self.revision
        ));
        ensure_private_dir(&profiles)?;
        ensure_private_dir(&home)?;
        super::profile::isolate(spec, cmd, &home);
        self.apply(cmd)?;
        match api {
            Api::ResponsesHelper => {
                // Use flags on this child only. Its credential is read from
                // the environment, never from a TOML file or command line.
                cmd.args(["-c","model_provider=\"agentdrome_proxy\""])
                    .arg("-c").arg(format!(
                        "model_providers.agentdrome_proxy={{name=\"Agentdrome\",wire_api=\"responses\",base_url=\"{}\",env_key=\"AGENTDROME_PROXY_KEY\",request_max_retries=0,stream_max_retries=0}}",
                        self.base_url))
                    .arg("--model").arg(&self.model);
            }
            Api::GeminiEnvironment => {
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
                cmd.env("GEMINI_MODEL", &self.model);
            }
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
    let spec = lookup(app).context("不支持的本机应用")?;
    ensure!(
        spec.direct.is_some() || !spec.proxy_only.is_empty(),
        "此应用没有本机代理协议"
    );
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
            && matches!(
                spec.route(&grant.protocol),
                Some(Route::Direct(_) | Route::ProxyOnly)
            )
            && grant.api_key.starts_with("adp-")
            && grant.base_url == format!("http://127.0.0.1:{}/proxy/{app}{suffix}", endpoint.port),
        "本机代理地址或会话不匹配"
    );
    if native {
        grant.profile(&mut command, dir)?;
    } else {
        grant.apply(&mut command)?;
    }
    command.args(args);
    use std::os::unix::process::CommandExt;
    Err(command.exec().into())
}
