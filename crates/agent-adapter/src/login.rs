//! Explicit local verification. A successful official login, the selected
//! managed profile and a confirmed workspace are three different signals.
#[cfg(target_os = "linux")]
use crate::profile::Native;
use crate::spec;
use agentdrome_native_spec::Identity;
use agentdrome_plugin_sdk::Call;
#[cfg(target_os = "linux")]
use agentdrome_plugin_sdk::Context;
#[cfg(target_os = "linux")]
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

pub(crate) fn verified_profile(call: &Call, state: &Value) -> bool {
    if !call.input["account_id"].is_string()
        || state["account_id"] != call.input["account_id"]
        || state["app"] != call.app
        || state["instance"] != call.instance
        || state["status"] != "authenticated"
    {
        return false;
    }
    match spec(&call.app).map(|a| a.identity) {
        Ok(Identity::Workspace) => {
            state["quota"]["status"] == "ready"
                && state["quota"]["pool_ref"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        }
        Ok(Identity::MatchedAccount) => state["observed_account_id"] == call.input["account_id"],
        Ok(Identity::SharedKeyring) | Err(_) => false,
    }
}

/// A MatchedAccount adapter provides an independent observed_account_id
/// in its private evidence. The observation never enters the public reply.
#[cfg(target_os = "linux")]
pub fn verify(
    ctx: &mut Context,
    call: &Call,
    current: impl FnOnce(&str) -> Result<Value>,
    managed: impl FnOnce(&Call, &Native) -> Value,
) -> Result<Value> {
    spec(&call.app)?;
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

pub(crate) fn decide(call: &Call, evidence: Value) -> Value {
    if evidence["app"] != call.app
        || evidence["instance"] != call.instance
        || evidence["account_id"] != call.input["account_id"]
    {
        return report(call, "unverified", "unknown");
    }
    let login = evidence["status"].as_str().unwrap_or("unknown");
    let warnings = evidence["warnings"].as_array();
    let identity = spec(&call.app).ok().map(|a| a.identity);
    let mismatch = warnings.is_some_and(|items| {
        items
            .iter()
            .any(|v| v == "file_runtime_account_mismatch" || v == "cli_hub_disagree")
    }) || identity == Some(Identity::MatchedAccount)
        && call.input["account_id"].is_string()
        && evidence["observed_account_id"].is_string()
        && evidence["observed_account_id"] != call.input["account_id"];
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
    if status == "verified"
        && identity == Some(Identity::Workspace)
        && evidence["quota"]["plan"].is_string()
    {
        result["plan"] = evidence["quota"]["plan"].clone();
    }
    result
}

// Project only the approved fields. Never return a CLI response, server
// identity, storage path or an internal quota pool reference.
fn report(call: &Call, status: &str, login: &str) -> Value {
    let selected = call.input["account_id"].is_string();
    let identity = spec(&call.app).ok().map(|a| a.identity);
    let message = match status {
        "verified" if identity == Some(Identity::Workspace) => {
            "此受管目录和对应的客户端服务报告同一工作区。此结果只代表本次检查，不核实账号显示名称。"
        }
        "verified" => "此受管目录中的本机登录记录与所选账号一致。此结果只代表本次检查。",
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
        _ if identity == Some(Identity::SharedKeyring) => {
            "系统钥匙串可能共享，无法确认所选身份。请在客户端中核对实际账号。"
        }
        _ if selected && identity == Some(Identity::Workspace) => {
            "请核对所选目录中的官方登录。仅当该目录的客户端服务运行且工作区与本机记录一致时，才能核实所选账号。"
        }
        _ if selected => "未能核实此受管目录中的登录身份。请在本机重新核对账号。",
        _ => "未能核实默认登录。请检查官方客户端的登录状态和本机服务。",
    };
    let mut value = json!({"app":call.app,"instance":call.instance,"status":status,
        "scope":if selected {"managed_cli"} else {"current_login"},
        "login_status":login,"verified":status=="verified","message":message});
    if selected {
        value["account_id"] = call.input["account_id"].clone();
    }
    if identity == Some(Identity::SharedKeyring) {
        value["warnings"] = json!(["system_keyring_may_be_shared"]);
    }
    value
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn invocation(app: &str, id: Uuid) -> Call {
        serde_json::from_value(json!({
            "capability":"account.verify", "app":app, "node":"test", "local_node":"test",
            "instance":"default", "phase":"query", "input":{"account_id":id}
        }))
        .unwrap()
    }

    #[test]
    fn verification_uses_only_the_registered_identity_proof() {
        let selected = Uuid::new_v4();
        let other = Uuid::new_v4();
        for adapter in agentdrome_native_spec::ADAPTERS {
            let call = invocation(adapter.app, selected);
            let mut evidence = json!({"app":adapter.app,"instance":"default",
                "account_id":selected,"status":"authenticated"});
            assert_eq!(decide(&call, evidence.clone())["status"], "unverified");
            evidence["quota"] =
                json!({"status":"ready","pool_ref":"private-pool","plan":"synthetic"});
            let workspace = decide(&call, evidence.clone());
            assert_eq!(
                workspace["verified"],
                adapter.identity == Identity::Workspace
            );
            assert!(!workspace.to_string().contains("private-pool"));
            evidence["observed_account_id"] = json!(other);
            let mismatch = decide(&call, evidence.clone());
            if adapter.identity == Identity::MatchedAccount {
                assert_eq!(mismatch["status"], "login_mismatch");
            }
            assert!(!mismatch.to_string().contains(&other.to_string()));
            evidence["observed_account_id"] = json!(selected);
            let proof = decide(&call, evidence.clone());
            assert_eq!(
                proof["verified"],
                adapter.identity != Identity::SharedKeyring
            );
            assert_eq!(
                proof["plan"].is_string(),
                adapter.identity == Identity::Workspace
            );
            assert!(proof.get("observed_account_id").is_none());
            evidence["account_id"] = json!(other);
            assert_eq!(decide(&call, evidence)["status"], "unverified");
        }
    }

    #[test]
    fn unknown_clients_cannot_request_even_the_default_login() {
        let temp = tempfile::tempdir().unwrap();
        let mut ctx = Context::for_test(temp.path());
        let mut call = invocation("unregistered", Uuid::new_v4());
        call.input = json!({});
        assert!(verify(&mut ctx, &call, |_| panic!(), |_, _| panic!()).is_err());
        assert!(crate::managed::profiles(&ctx, &call.app).is_err());
    }
}
