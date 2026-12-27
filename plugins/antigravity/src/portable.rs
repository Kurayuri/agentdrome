//! Read-only official Antigravity commands on macOS and Windows.
use crate::quota_fields::parse;
use agentdrome_agent_adapter::{
    portable::{self, Cli, Client},
    quota::observation,
};
use agentdrome_plugin_sdk::Call;
use anyhow::Result;
use serde_json::Value;

pub fn run() -> Result<()> {
    portable::serve(Client {
        app: "agy",
        name: "Antigravity",
        // Some releases treat unknown words (including "login") as a prompt.
        // Start the official interactive sign-in flow with no arguments.
        login_command: "agy",
        quota_source: "agy usage --json",
        runtime_status,
        login_status,
        collect,
    })
}

fn login_status(cli: &Cli) -> &'static str {
    if !cli.supports("login", "--status") {
        return "unknown";
    }
    match cli.status(&["login", "--status"]) {
        Some(0) => "authenticated",
        Some(1) => "signed_out",
        _ => "unknown",
    }
}

fn runtime_status(cli: &Cli) -> &'static str {
    if !cli.supports("server", "status") {
        return "unknown";
    }
    let Ok(bytes) = cli.success(&["server", "status"], 4) else {
        return "unknown";
    };
    // Extract only the named status. The rest can include paths, addresses,
    // login details, and information about work in other clients.
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Some((label, status)) = line.split_once(':')
            && label.trim().eq_ignore_ascii_case("status")
        {
            return match status.trim() {
                "running" => "running",
                "inactive" => "stopped",
                "unreachable" => "unhealthy",
                _ => "unknown",
            };
        }
    }
    "unknown"
}

fn collect(cli: &Cli, _: &Call) -> Result<Value> {
    if !cli.supports("usage", "--json") {
        return observation("agy", "unknown", "unsupported", vec![]);
    }
    let result = cli
        .success(&["usage", "--json"], 16)
        .and_then(|bytes| parse(&serde_json::from_slice(&bytes)?));
    match result {
        Ok(metrics) if !metrics.is_empty() => observation("agy", "native", "ok", metrics),
        _ => observation("agy", "unknown", "unavailable", vec![]),
    }
}
