mod account;
mod cli;
mod hub;
mod profile;

use agentdrome_agent_adapter::{
    managed, manifest,
    profile::Native,
    runtime::{Desktop, Runtime},
};
use agentdrome_platform::{command::executable, files::home, proxy::Proxy};
use agentdrome_plugin_sdk::{Call, Context, Phase, serve};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{env, path::PathBuf, process::Command};

pub(super) fn run(standalone: bool) -> Result<()> {
    serve(
        managed::capabilities(
            hub::update::capabilities(manifest(
                "antigravity",
                "agy",
                "Antigravity",
                "配置独立的 Antigravity CLI，启动时使用 agentdrome launch agy。桌面和 SSH Hub 仍使用各自的原生登录。",
            )),
            standalone,
        ),
        handle,
    )
}

fn gemini_dir() -> Result<PathBuf> {
    Ok(env::var_os("AGENTDROME_AGY_HOME")
        .or_else(|| env::var_os("GEMINI_CLI_HOME"))
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".gemini")))
}

fn desktop() -> Result<impl Runtime> {
    let path = home()?.join("Application/antigravity/Antigravity-x64/antigravity");
    Ok(Desktop {
        executable: executable(&path),
        prepare: |cmd: &mut Command, _proxy: &Proxy, _apply: bool| {
            cmd.env("SHELL", "/bin/sh");
            Ok(())
        },
    })
}

fn shared_keyring(call: &Call) -> Value {
    json!({"app":"agy","instance":call.instance,"source":"managed_cli","status":"unknown",
        "account_id":call.input["account_id"],"warnings":["system_keyring_may_be_shared"],
        "quota":{"status":"unverified"}})
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.app == "agy" && matches!(call.instance.as_str(), "default" | "desktop"),
        "invalid Antigravity target"
    );
    if call.capability.starts_with("managed.") {
        return managed::handle(
            ctx,
            call,
            managed::Rules {
                provider: profile::verify_active,
                ..Default::default()
            },
        );
    }
    if call.capability == "runtime.diagnostics" {
        return hub::diagnostics::check(call);
    }
    if call.capability.starts_with("hub.") {
        return hub::update::handle(call);
    }
    if call.capability.starts_with("instance.")
        || call.capability == "runtime.launch" && call.input.get("instance_id").is_some()
    {
        return agentdrome_agent_adapter::instances::handle(ctx, call);
    }
    if call.capability == "account.check" {
        return agentdrome_agent_adapter::instances::batch(ctx, call, |scoped, _| {
            shared_keyring(scoped)
        });
    }
    if call.capability == "account.verify" {
        return agentdrome_agent_adapter::login::verify(
            ctx,
            call,
            account::verify,
            |call, profile| profile.status(call, |home| cli::check_login(Some(home))),
        );
    }
    if let Some(profile) = Native::selected(ctx, call)? {
        return Ok(match call.capability.as_str() {
            "account.login" => profile.login("agy"),
            // CLI home isolation does not isolate the system keyring. Do not
            // even run the usage command for an explicitly selected account.
            "account.status" if call.input["quota"] == true => shared_keyring(call),
            "quota.native" => json!({"status":"unverified","metrics":[]}),
            "account.status" => profile.status(call, |home| cli::check_login(Some(home))),
            "runtime.launch" => agentdrome_agent_adapter::transcripts::launch(
                ctx,
                &call.app,
                profile.launch(),
                None,
            )?,
            _ => bail!("unsupported Antigravity account operation"),
        });
    }
    match call.capability.as_str() {
        "runtime.transcripts" => agentdrome_agent_adapter::transcripts::list(ctx, "agy"),
        "runtime.launch" => profile::launch(ctx),
        "account.status" if call.input["quota"] == true => Ok(cli::quota_status(&call.instance)),
        "account.status" => account::status(&call.instance),
        "quota.native" => {
            ensure!(
                call.instance == "default"
                    && call.phase == Phase::Apply
                    && call.input["scope"] == "current"
                    && call.input.get("pool_ref").is_none(),
                "invalid subscription target"
            );
            Ok(cli::query())
        }
        "account.login" => Ok(
            json!({"app":"agy","status":"action_required","command":"agy","scope":"current_login",
            "message":"请在目标节点的终端使用与默认客户端相同的配置目录，打开 AGY 并按官方提示登录。请在客户端核对实际账号。登录可能影响共享钥匙串的其他实例。",
            "warnings":["system_keyring_may_be_shared"]}),
        ),
        "provider.activate" => profile::activate(ctx, call),
        "provider.selection" => agentdrome_agent_adapter::selection::history(ctx, call),
        "provider.rollback" => profile::rollback(ctx, call),
        "provider.deactivate" => {
            agentdrome_agent_adapter::provider::Provider::deactivate(ctx, call)
        }
        "quota.collect" if call.phase == Phase::Preview => {
            Ok(json!({"app":"agy","source":"agy usage --json","network":true,"inference":false}))
        }
        "quota.collect" => cli::collect(),
        action if action.starts_with("runtime.") => {
            if call.instance == "desktop" {
                desktop()?.dispatch(call)
            } else {
                hub::Hub::local()?.dispatch(call)
            }
        }
        _ => bail!("unsupported Antigravity capability"),
    }
}
