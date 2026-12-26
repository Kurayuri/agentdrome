use super::{
    daemon::Daemon,
    quota,
    rpc::{Rejected, Rpc},
};
use agentdrome_agent_adapter::account;
use agentdrome_agent_adapter::profile::Native;
use agentdrome_platform::files::{home, read_owned};
use agentdrome_plugin_sdk::Call;
use anyhow::Result;
use serde_json::{Value, json};
use std::{env, path::PathBuf};

pub fn check_profile(home: &std::path::Path) -> Option<bool> {
    let bin = Daemon::installed().0?;
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["login", "status"]).env("CODEX_HOME", home);
    for name in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_ACCESS_TOKEN",
        "OPENAI_ORG_ID",
        "OPENAI_PROJECT_ID",
    ] {
        cmd.env_remove(name);
    }
    let result =
        agentdrome_platform::command::run(&mut cmd, std::time::Duration::from_secs(5)).ok()?;
    // The official CLI guarantees only exit 0. Errors can also be configuration failures.
    if result.status.success() {
        Some(true)
    } else {
        None
    }
}

pub fn status(instance: &str) -> Result<Value> {
    observe(instance, false)
}

pub fn verify(instance: &str) -> Result<Value> {
    observe(instance, true)
}

pub fn verify_managed(call: &Call, profile: &Native) -> Value {
    let mut state = quota::inspect(call, Some(profile.home()));
    if state["status"] == "unknown" {
        // A successful CLI status alone cannot establish the workspace.
        state["status"] = profile.status(call, check_profile)["status"].clone();
    }
    state
}

pub(super) fn default_home() -> Result<PathBuf> {
    Ok(env::var_os("AGENTDROME_CODEX_HOME")
        .or_else(|| env::var_os("CODEX_HOME"))
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".codex")))
}

fn observe(instance: &str, verify: bool) -> Result<Value> {
    let daemon = Daemon::installed();
    let root = default_home()?;
    let file = read_owned(&root.join("auth.json"), 512 * 1024)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let account_data = daemon
        .connect()
        .and_then(|(mut client, _)| client.request("account/read", json!({"refreshToken":false})));
    if let Ok(data) = account_data {
        return Ok(describe(instance, &data, file.as_ref()));
    }
    if verify
        && let Err(error) = account_data
        && error
            .downcast_ref::<Rejected>()
            .is_some_and(|e| e.0 == "auth_expired")
    {
        return Ok(account(
            "codex",
            instance,
            "daemon",
            "auth_expired",
            "native",
            vec![],
        ));
    }
    let mode = match file.as_ref() {
        Some(value) if value["tokens"].is_object() => "chatgpt",
        Some(value) if value["OPENAI_API_KEY"].is_string() => "api_key",
        _ => "unknown",
    };
    if verify && root.is_dir() && check_profile(&root) == Some(true) {
        return Ok(account(
            "codex",
            instance,
            "cli",
            "authenticated",
            mode,
            vec![],
        ));
    }
    let status = if file.is_none() && daemon.0.is_none() {
        "unavailable"
    } else {
        "unknown"
    };
    Ok(account(
        "codex",
        instance,
        "local_metadata",
        status,
        mode,
        vec!["daemon_account_unverified"],
    ))
}

fn describe(instance: &str, reply: &Value, file: Option<&Value>) -> Value {
    let live = &reply["account"];
    let mut warnings = Vec::new();
    if let (Some(local), Some(running)) = (
        file.and_then(|f| f["tokens"]["account_id"].as_str()),
        reply["workspaceRouting"]["chatgptAccountId"].as_str(),
    ) && local != running
    {
        warnings.push("file_runtime_account_mismatch");
    }
    let (status, mode) = match live["type"].as_str() {
        Some("chatgpt") => ("authenticated", "chatgpt"),
        Some("apiKey") => ("authenticated", "api_key"),
        Some("chatgptAuthTokens") => ("authenticated", "external"),
        _ if reply["requiresOpenaiAuth"] == false => ("unknown", "custom_provider"),
        _ if reply.get("account").is_some_and(Value::is_null) => ("signed_out", "native"),
        _ => ("unknown", "unknown"),
    };
    account("codex", instance, "daemon", status, mode, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_and_disk_are_distinct_and_no_identifiers_leak() {
        let local = json!({"tokens":{"account_id":"local-private"}});
        let live = json!({"account":{"type":"chatgpt","email":"secret@example.com"},"workspaceRouting":{"chatgptAccountId":"runtime-private"}});
        let result = describe("default", &live, Some(&local));
        assert_eq!(result["authenticated"], true);
        assert_eq!(result["warnings"][0], "file_runtime_account_mismatch");
        assert!(!result.to_string().contains("private"));
        assert!(!result.to_string().contains("secret"));
        let custom = describe(
            "default",
            &json!({"account":null,"requiresOpenaiAuth":false}),
            None,
        );
        assert_eq!(custom["mode"], "custom_provider");
        assert!(custom["authenticated"].is_null());
    }
}
