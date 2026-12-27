mod account;
mod daemon;
mod diagnostics;
mod provider;
mod quota;
mod rpc;

use agentdrome_agent_adapter::{managed, manifest, runtime::Runtime};
use agentdrome_plugin_sdk::{Call, Context, Phase, serve};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

pub(super) fn run(standalone: bool) -> Result<()> {
    let manifest = manifest(
        "codex",
        "codex",
        "Codex",
        "Responses 更新新会话的默认路由。原生账号仅配置 agentdrome launch codex 的独立 CLI，普通交互启动时指定所选模型。",
    )
    .capability(diagnostics::align::capability())
    .capability(quota::proof::capability());
    serve(managed::capabilities(manifest, standalone), handle)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.app == "codex" && matches!(call.instance.as_str(), "default" | "desktop"),
        "invalid Codex target"
    );
    if call.capability.starts_with("managed.") {
        return managed::handle(
            ctx,
            call,
            managed::Rules {
                patch: provider::validate_patch,
                ..Default::default()
            },
        );
    }
    if call.capability == "runtime.diagnostics" {
        return diagnostics::check(call);
    }
    if call.capability == "runtime.align" {
        return diagnostics::align::handle(call);
    }
    if call.capability.starts_with("instance.")
        || call.capability == "runtime.launch" && call.input.get("instance_id").is_some()
    {
        return agentdrome_agent_adapter::instances::handle(ctx, call);
    }
    if call.capability == "account.check" {
        return agentdrome_agent_adapter::instances::batch(ctx, call, |scoped, home| {
            quota::inspect(scoped, Some(home))
        });
    }
    if call.capability == "account.verify_default" {
        return quota::proof::verify(call);
    }
    if call.capability == "account.verify" {
        return agentdrome_agent_adapter::login::verify(
            ctx,
            call,
            account::verify,
            account::verify_managed,
        );
    }
    if let Some(profile) = agentdrome_agent_adapter::profile::Native::selected(ctx, call)? {
        return Ok(match call.capability.as_str() {
            "account.login" => profile.login("codex"),
            "account.status" if call.input["quota"] == true => {
                quota::inspect(call, Some(profile.home()))
            }
            "account.status" => profile.status(call, account::check_profile),
            "quota.native" => quota::query(call, Some(profile.home()))?,
            "runtime.launch" => agentdrome_agent_adapter::transcripts::launch(
                ctx,
                &call.app,
                profile.launch(),
                None,
            )?,
            _ => bail!("unsupported Codex account operation"),
        });
    }
    match call.capability.as_str() {
        "runtime.transcripts" => agentdrome_agent_adapter::transcripts::list(ctx, "codex"),
        "runtime.launch" => provider::launch(ctx),
        "account.status" if call.input["quota"] == true => Ok(quota::inspect(call, None)),
        "account.status" => account::status(&call.instance),
        "quota.native" => quota::query(call, None),
        "account.login" => Ok(
            json!({"status":"action_required","command":"codex login","app":"codex","scope":"current_login",
                "message":"请在目标节点的终端使用与默认客户端相同的 CODEX_HOME，按官方浏览器提示登录。完成后在该节点核实默认登录。不会授权其他节点。"}),
        ),
        "provider.activate" => provider::activate(ctx, call),
        "provider.selection" => agentdrome_agent_adapter::selection::history(ctx, call),
        "provider.rollback" => provider::rollback(ctx, call),
        "provider.deactivate" => {
            agentdrome_agent_adapter::provider::Provider::deactivate(ctx, call)
        }
        "quota.collect" if call.phase == Phase::Preview => Ok(
            json!({"app":"codex","source":"account/rateLimits/read","network":true,"inference":false}),
        ),
        "quota.collect" => quota::collect(call),
        action if action.starts_with("runtime.") => {
            if call.instance == "desktop" {
                daemon::desktop().dispatch(call)
            } else {
                daemon::Daemon::installed().dispatch(call)
            }
        }
        _ => bail!("unsupported Codex capability"),
    }
}
