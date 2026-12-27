//! Local, user-selected official clients. No implicit executable discovery,
//! profile inspection, account selection, provider writes or daemon controls.
mod command;

use agentdrome_native_spec::{Adapter, Identity};
use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Context as _, Result, ensure};
pub use command::Cli;
use serde_json::{Value, json};

pub struct Client {
    pub app: &'static str,
    pub name: &'static str,
    pub login_command: &'static str,
    pub quota_source: &'static str,
    pub runtime_status: fn(&Cli) -> &'static str,
    pub login_status: fn(&Cli) -> &'static str,
    pub collect: fn(&Cli, &Call) -> Result<Value>,
}

fn manifest(client: &Client, owner: &str) -> Manifest {
    let local = |id: &str, name: &str, effect, resource: &str, required: &[&str]| {
        Capability::new(id, name, effect)
            .visibility(Visibility::Local)
            .resource(resource)
            .input(json!({"type":"object","properties":{},"additionalProperties":false}))
            .output(json!({"type":"object","required":required}))
    };
    Manifest::new(
        owner,
        client.name,
        "本机官方 CLI 登录状态、登录指引和订阅配额",
    )
    .app(client.app)
    .instance("default")
    .capability(
        super::runtime_status()
            .visibility(Visibility::Local)
            .description("检查已指定的官方 CLI。不会启动、停止或重启共享服务。"),
    )
    .capability(local(
        "account.status",
        "本机登录状态",
        Effect::Read,
        "account",
        &["app", "instance", "status", "source", "warnings"],
    ))
    .capability(
        local(
            "account.login",
            "官方登录指引",
            Effect::Read,
            "account",
            &["status", "command"],
        )
        .description("在本机终端使用已指定的官方客户端完成授权。"),
    )
    .capability(
        local(
            "account.verify",
            "核实本机登录",
            Effect::Read,
            "account",
            &[
                "app",
                "instance",
                "scope",
                "status",
                "login_status",
                "verified",
                "message",
            ],
        )
        .description("只核实当前登录状态。不会认证受管账号的身份。"),
    )
    .capability(
        local(
            "quota.collect",
            "查询当前订阅配额",
            Effect::Refresh,
            "quota",
            &["id", "app", "provider", "at", "status", "metrics"],
        )
        .description("由已指定的官方客户端查询当前登录的配额，可能访问网络，不发送模型请求。"),
    )
}

fn setup_message(spec: &Adapter) -> String {
    format!(
        "请在启动节点的终端用 {} 指定可信的官方程序 {}{} 的绝对路径。若设置了 {}，请核对配置目录是否存在。设置后重启节点，再打开登录指引。",
        spec.binary_env,
        spec.program,
        std::env::consts::EXE_SUFFIX,
        spec.override_env
    )
}

pub fn serve(client: Client) -> Result<()> {
    let spec = super::spec(client.app)?;
    agentdrome_plugin_sdk::serve(manifest(&client, spec.owner), |_, call| {
        ensure!(
            call.app == client.app
                && call.instance == "default"
                && !call.node.is_empty()
                && call.node == call.local_node
                && call.input == json!({}),
            "仅支持本机默认 CLI 的当前登录"
        );
        let warnings = if spec.identity == Identity::SharedKeyring {
            vec!["system_keyring_may_be_shared"]
        } else {
            vec![]
        };
        let cli = Cli::configured(spec).ok();
        match call.capability.as_str() {
            "account.login" => {
                // Show names from the adapter contract, never profile paths or
                // values from the service environment. Do not launch the CLI.
                let message = if cli.is_some() {
                    format!(
                        "在本机终端将命令中的 {} 换成 {} 指定的程序绝对路径。若节点设置了 {}，登录前请将 {} 指向同一目录。授权信息只在官方客户端输入，完成后再核实本机登录。",
                        spec.program, spec.binary_env, spec.override_env, spec.home_env
                    )
                } else {
                    setup_message(spec)
                };
                Ok(
                    json!({"app":client.app,"instance":"default","scope":"current_login",
                    "status":"action_required","command":client.login_command,"warnings":warnings,
                    "configured":cli.is_some(),"message":message}),
                )
            }
            "runtime.status" => {
                let mut value = json!({"app":client.app,"instance":"default","target":"cli",
                    "status":cli.as_ref().map_or("unavailable",client.runtime_status),
                    "configured":cli.is_some()});
                if cli.is_none() {
                    value["reason"] = json!("client_not_configured");
                    value["message"] = json!(setup_message(spec));
                }
                Ok(value)
            }
            "account.status" | "account.verify" => {
                let status = cli.as_ref().map_or("unavailable", client.login_status);
                let state =
                    super::account(client.app, "default", "cli", status, "native", warnings);
                let mut result = if call.capability == "account.verify" {
                    super::login::decide(call, state)
                } else {
                    state
                };
                if cli.is_none() {
                    result["reason"] = json!("client_not_configured");
                    result["message"] = json!(setup_message(spec));
                }
                Ok(result)
            }
            "quota.collect" => {
                let cli = cli.with_context(|| setup_message(spec))?;
                let preview = json!({"app":client.app,"scope":"current_login",
                    "source":client.quota_source,"network":true,"inference":false,
                    "revision":cli.revision,"warnings":warnings,
                    "message":"确认后将使用此官方 CLI 查询当前登录的订阅配额，可能访问网络，不发送模型请求。"});
                if call.phase == Phase::Preview {
                    return Ok(preview);
                }
                // Host-confirmed calls carry their original preview. A nested
                // sync call has none, even if it was scheduled automatically.
                if let Some(confirmed) = &call.preview {
                    ensure!(confirmed == &preview, "客户端或配置已变化，请重新预览。");
                } else {
                    let opt_in = spec
                        .background_quota_env
                        .context("当前客户端未提供自动采集")?;
                    ensure!(
                        std::env::var(opt_in).as_deref() == Ok("1"),
                        "请先在本机显式启用 {}=1，或单独预览并确认配额查询。",
                        opt_in
                    );
                }
                (client.collect)(&cli, call).context("未获得有效的官方配额数据")
            }
            _ => anyhow::bail!("unsupported capability"),
        }
    })
}
