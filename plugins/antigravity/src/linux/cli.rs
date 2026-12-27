use crate::quota_fields::parse;
use agentdrome_agent_adapter::quota::{Metric, observation};
use agentdrome_platform::command::{configured, run, run_help};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub fn installed() -> Option<PathBuf> {
    configured("agy", "AGENTDROME_AGY_BIN")
}

pub fn command(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    if let Some(home) = std::env::var_os("AGENTDROME_AGY_HOME") {
        cmd.env("GEMINI_CLI_HOME", home);
    }
    cmd
}

/// Guard against older versions treating an unfamiliar subcommand as a prompt.
fn supports(bin: &Path, subcommand: &str, flag: &str) -> bool {
    let Ok(result) = run_help(
        command(bin).args(["help", subcommand]),
        Duration::from_secs(4),
    ) else {
        return false;
    };
    let text = String::from_utf8_lossy(&result.stdout);
    if !result.status.success() || text.to_ascii_lowercase().contains("unknown subcommand") {
        return false;
    }
    let mut found = false;
    for line in text.lines().map(str::trim_start) {
        // A fallback to general help or another command cannot authorize a call.
        if line.starts_with("Usage of agy:") {
            return false;
        }
        let mut words = line.split_whitespace();
        let option = match words.next() {
            Some("Usage:") => {
                if words.next() != Some("agy") || words.next() != Some(subcommand) {
                    return false;
                }
                words.next()
            }
            // Older clients may print only a short synopsis, e.g. usage --json.
            Some(command) if command == subcommand => words.next(),
            Some(short) if matches!(short.as_bytes(), [b'-', _, b',']) => words.next(),
            first => first,
        };
        found |= option == Some(flag);
    }
    found
}

pub fn check_login(home: Option<&Path>) -> Option<bool> {
    let bin = installed()?;
    if !supports(&bin, "login", "--status") {
        return None;
    }
    let mut cmd = command(&bin);
    if let Some(home) = home {
        cmd.env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("XDG_CACHE_HOME", home.join(".cache"));
        for name in [
            "GEMINI_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "GEMINI_CLI_HOME",
            "GOOGLE_API_KEY",
            "GEMINI_MODEL",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_GENAI_USE_ENTERPRISE",
        ] {
            cmd.env_remove(name);
        }
    }
    let output = run(cmd.args(["login", "--status"]), Duration::from_secs(5)).ok()?;
    match output.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

pub fn quota_status(instance: &str) -> Value {
    let login = check_login(None);
    let available = match installed() {
        None => "unavailable",
        Some(bin) if !supports(&bin, "usage", "--json") => "unsupported",
        Some(_) if login == Some(false) => "auth_expired",
        Some(_) => "ready",
    };
    let status = match login {
        Some(true) => "authenticated",
        Some(false) => "signed_out",
        None => "unknown",
    };
    json!({"app":"agy","instance":instance,"source":"cli","status":status,
        "warnings":["system_keyring_may_be_shared"],"quota":{"status":available}})
}

fn measure() -> Result<Vec<Metric>, &'static str> {
    let bin = installed().ok_or("unavailable")?;
    if !supports(&bin, "usage", "--json") {
        return Err("unsupported");
    }
    let started = std::time::Instant::now();
    let deadline = Duration::from_secs(18);
    let output = run(command(&bin).args(["usage", "--json"]), deadline).map_err(|_| {
        if started.elapsed() >= deadline {
            "timeout"
        } else {
            "unavailable"
        }
    })?;
    let data: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
        if output.status.success() {
            "invalid_response"
        } else {
            "unavailable"
        }
    })?;
    match data["status"].as_str() {
        Some("UNAUTHENTICATED" | "AUTH_EXPIRED" | "PERMISSION_DENIED") => {
            return Err("auth_expired");
        }
        Some("RESOURCE_EXHAUSTED" | "RATE_LIMITED") => return Err("rate_limited"),
        Some("DEADLINE_EXCEEDED") => return Err("timeout"),
        _ if !output.status.success() => return Err("unavailable"),
        _ => (),
    }
    let metrics = parse(&data).map_err(|_| "invalid_response")?;
    if metrics.is_empty() {
        return Err("unavailable");
    }
    Ok(metrics)
}

pub fn query() -> Value {
    match measure() {
        Ok(metrics) => json!({"status":"ok","metrics":metrics}),
        Err(reason) => json!({"status":reason,"metrics":[]}),
    }
}

pub fn collect() -> Result<Value> {
    match measure() {
        Ok(metrics) => observation("agy", "native", "ok", metrics),
        Err("unsupported") => observation("agy", "unknown", "unsupported", vec![]),
        Err(_) => observation("agy", "unknown", "unavailable", vec![]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn preserves_percent_count_and_unknown_reset() {
        let data = json!({"status":"SUCCESS","command":{"data":{"groups":[{"name":"Group A","buckets":[
            {"id":"a","window":"5h","remaining_fraction":0.25,"reset_time":"2027-01-01T00:00:00Z"},
            {"id":"b","remaining_count":3},{"id":"c"}]}]}}});
        let result = parse(&data).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].percent, Some(75.0));
        assert_eq!(result[0].reset_at, Some(1798761600));
        assert_eq!(result[1].remaining, Some(3.0));
        assert_eq!(result[1].reset_at, None);
        assert!(
            parse(&json!({"groups":[{"buckets":[{"id":"a","remaining_fraction":2}]}]})).is_err()
        );
    }
}
