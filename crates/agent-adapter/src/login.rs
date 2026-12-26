//! Explicit local verification. A successful official login, the selected
//! managed profile and a confirmed workspace are three different signals.
use crate::profile::Native;
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

pub(crate) fn verified_profile(call: &Call, state: &Value) -> bool {
    // A shared keyring cannot identify a managed AGY profile.
    call.app == "codex"
        && call.input["account_id"].is_string()
        && state["account_id"] == call.input["account_id"]
        && state["app"] == call.app
        && state["instance"] == call.instance
        && state["status"] == "authenticated"
        && state["quota"]["status"] == "ready"
        && state["quota"]["pool_ref"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
}

pub fn verify(
    ctx: &mut Context,
    call: &Call,
    current: impl FnOnce(&str) -> Result<Value>,
    managed: impl FnOnce(&Call, &Native) -> Value,
) -> Result<Value> {
    ensure!(
        call.instance == "default" && !call.node.is_empty() && call.node == call.local_node,
        "请在目标节点的默认实例核实登录"
    );
    let Some(value) = call.input.get("account_id") else {
        ensure!(
            call.input.get("account_revision").is_none(),
            "核实指定修订需要账号 ID"
        );
        return Ok(decide(call, current(&call.instance)?));
    };
    let id = value.as_str().context("请提供本机账号 ID")?;
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "本机账号 ID 无效");
    let Ok(profile) = Native::lookup(ctx, &call.app, id) else {
        return Ok(report(call, "binding_missing", "unknown"));
    };
    let Some(revision) = profile.revision() else {
        return Ok(report(call, "binding_changed", "unknown"));
    };
    if call
        .input
        .get("account_revision")
        .is_some_and(|v| v.as_u64() != Some(revision))
    {
        return Ok(report(call, "binding_changed", "unknown"));
    }
    let evidence = managed(call, &profile);
    // A concurrent edit or deletion invalidates the entire observation.
    if Native::lookup(ctx, &call.app, id)
        .ok()
        .and_then(|p| p.revision())
        != Some(revision)
    {
        return Ok(report(call, "binding_changed", "unknown"));
    }
    let mut result = decide(call, evidence);
    result["account_revision"] = json!(revision);
    Ok(result)
}

fn decide(call: &Call, evidence: Value) -> Value {
    if evidence["app"] != call.app
        || evidence["instance"] != call.instance
        || evidence["account_id"] != call.input["account_id"]
    {
        return report(call, "unverified", "unknown");
    }
    let login = evidence["status"].as_str().unwrap_or("unknown");
    let warnings = evidence["warnings"].as_array();
    let mismatch = warnings.is_some_and(|items| {
        items
            .iter()
            .any(|v| v == "file_runtime_account_mismatch" || v == "cli_hub_disagree")
    });
    let status = if mismatch {
        "login_mismatch"
    } else if evidence["quota"]["status"] == "auth_expired" || login == "auth_expired" {
        "auth_expired"
    } else if matches!(login, "signed_out" | "unavailable") {
        login
    } else if verified_profile(call, &evidence) {
        "verified"
    } else if login == "authenticated" && !call.input["account_id"].is_string() {
        "authenticated"
    } else {
        "unverified"
    };
    let mut result = report(call, status, login);
    if status == "verified" && evidence["quota"]["plan"].is_string() {
        result["plan"] = evidence["quota"]["plan"].clone();
    }
    result
}

// Project only the approved fields. Never return a CLI response, server
// identity, storage path or an internal quota pool reference.
fn report(call: &Call, status: &str, login: &str) -> Value {
    let selected = call.input["account_id"].is_string();
    let message = match status {
        "verified" => {
            "此受管目录和对应的 Codex 服务报告同一工作区。此结果只代表本次检查，不核实账号显示名称。"
        }
        "authenticated" => "默认客户端已登录。此结果不代表任何受管账号，也不证明上游授权仍然有效。",
        "auth_expired" => "官方客户端未获得有效授权。请在目标节点重新按登录指引授权，再核实登录。",
        "signed_out" => "当前未登录。请在目标节点按登录指引完成授权，再核实登录。",
        "binding_missing" => "未找到可用的本机原生账号。请刷新账号列表并重新选择。",
        "binding_changed" => "账号修订已变化或不可核实。请刷新账号列表，重新打开登录指引。",
        "login_mismatch" => {
            "本机记录或客户端之间的登录状态不一致。请先核对实际登录和运行中的实例。"
        }
        "unavailable" if selected => "受管目录不可用。请在目标节点先按登录指引完成授权。",
        "unavailable" => "请确认官方客户端已安装，并在目标节点核实其配置目录。",
        _ if call.app == "agy" => {
            "系统钥匙串可能共享，无法确认所选身份。请在 AGY 客户端中核对实际账号。"
        }
        _ if selected => {
            "请核对所选目录中的官方登录。仅当该目录的 Codex 服务运行且工作区与本机记录一致时，才能核实所选账号。"
        }
        _ => "未能核实默认登录。请检查官方客户端的登录状态和本机服务。",
    };
    let mut value = json!({"app":call.app,"instance":call.instance,"status":status,
        "scope":if selected {"managed_cli"} else {"current_login"},
        "login_status":login,"verified":status=="verified","message":message});
    if selected {
        value["account_id"] = call.input["account_id"].clone();
    }
    if call.app == "agy" {
        value["warnings"] = json!(["system_keyring_may_be_shared"]);
    }
    value
}
