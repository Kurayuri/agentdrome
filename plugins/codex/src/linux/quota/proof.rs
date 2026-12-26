//! A public quota listing is not a proof for running a task. Only the
//! default home and its already-running, same-user daemon can confirm one.
mod local;
mod route;

use super::{Client, Daemon, Rpc, identity, read, status};
use crate::linux::account::default_home;
use agentdrome_agent_adapter::account;
use agentdrome_plugin_sdk::{Call, Capability, Effect, Phase, Visibility};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

type Check<T> = std::result::Result<T, &'static str>;

pub(crate) fn capability() -> Capability {
    Capability::new("account.verify_default", "复核本机默认登录", Effect::Read)
        .visibility(Visibility::Local)
        .resource("account")
        .description("仅核对默认 Codex 登录、当前守护进程和原生路由。不刷新登录、不查询额度、不发送模型请求。")
        .input(json!({"type":"object","additionalProperties":false,"required":["quota","verify_default"],
            "properties":{"quota":{"const":true},"verify_default":{"const":true}}}))
        .output(json!({"type":"object","required":["app","instance","status","source","warnings","quota"]}))
}

pub(crate) fn verify(call: &Call) -> Result<Value> {
    ensure!(
        call.app == "codex"
            && call.instance == "default"
            && call.phase == Phase::Query
            && !call.local_node.is_empty()
            && call.node == call.local_node
            && call.input == json!({"quota":true,"verify_default":true}),
        "请在本机核对默认 Codex 登录"
    );
    let result = current(&call.node);
    let login = match &result {
        Ok(_) => "authenticated",
        Err("auth_expired") => "signed_out",
        Err(_) => "unknown",
    };
    let mut info = account("codex", "default", "daemon", login, "native", vec![]);
    info["quota"] = match result {
        Ok(pool) => json!({"status":"ready","pool_ref":pool,"verified_default":true}),
        Err(reason) => json!({"status":reason}),
    };
    Ok(info)
}

fn current(node: &str) -> Check<String> {
    let home = default_home().map_err(|_| "unverified")?;
    let before = local::Binding::read(&home, node)?;
    let socket = Daemon::installed()
        .profile_socket(&home)
        .map_err(|_| "unverified")?;
    let endpoint = local::socket_id(&socket)?;
    let mut client = Client::connect(&socket).map_err(status)?;
    confirm(&mut client, node, &home, &before)?;
    if local::socket_id(&socket).ok() != Some(endpoint)
        || local::Binding::read(&home, node).as_ref() != Ok(&before)
    {
        return Err("binding_changed");
    }
    Ok(before.pool)
}

fn confirm(rpc: &mut impl Rpc, node: &str, home: &Path, local: &local::Binding) -> Check<()> {
    let account = read(rpc)?;
    let pool = identity(node, &account, None)?.ok_or("unverified")?;
    // External auth tokens, CLI-only state, and custom providers are not
    // evidence of the default ChatGPT session.
    if account["account"]["type"] != "chatgpt" || account["requiresOpenaiAuth"] != true {
        return Err("unsupported");
    }
    if pool != local.pool {
        return Err("unverified");
    }
    let config = rpc
        .request("config/read", json!({"includeLayers":true}))
        .map_err(status)?;
    route::daemon(&config, home, local.has_config())?;
    // Bracket the configuration reads with two observations on the same
    // verified socket. A changed reply never yields a usable pool.
    let again = rpc
        .request("config/read", json!({"includeLayers":true}))
        .map_err(status)?;
    if again != config || read(rpc)? != account {
        return Err("binding_changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
