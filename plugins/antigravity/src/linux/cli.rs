use agentdrome_agent_adapter::quota::{Metric, metric, observation};
use agentdrome_platform::command::{configured, run};
use anyhow::{Context as _, Result, ensure};
use chrono::DateTime;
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
    let Ok(result) = run(
        command(bin).args(["help", subcommand]),
        Duration::from_secs(4),
    ) else {
        return false;
    };
    let text = String::from_utf8_lossy(&result.stdout);
    result.status.success()
        && text.contains(flag)
        && !text.to_ascii_lowercase().contains("unknown subcommand")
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

fn parse(data: &Value) -> Result<Vec<Metric>> {
    if let Some(status) = data["status"].as_str() {
        ensure!(status == "SUCCESS", "Antigravity quota query failed");
    }
    let groups = data
        .pointer("/command/data/groups")
        .or_else(|| data.get("groups"))
        .and_then(Value::as_array)
        .context("missing Antigravity quota groups")?;
    let mut metrics = vec![];
    for group in groups {
        let name = label(&group["name"]).unwrap_or("Antigravity");
        for bucket in group["buckets"]
            .as_array()
            .context("missing Antigravity quota buckets")?
        {
            let key = bucket["id"].as_str().context("missing quota bucket ID")?;
            ensure!(
                !key.is_empty()
                    && key.len() <= 128
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)),
                "invalid quota bucket ID"
            );
            let window = label(&bucket["window"]).unwrap_or(key);
            let reset = bucket["reset_time"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|date| date.timestamp())
                .filter(|n| *n > 0);
            let fraction = bucket["remaining_fraction"].as_f64();
            if let Some(n) = fraction {
                ensure!((0.0..=1.0).contains(&n), "invalid remaining quota fraction");
            }
            let mut item = metric(
                key.into(),
                format!("{name} {window}"),
                fraction.map(|n| 100.0 - n * 100.0),
                reset,
            );
            if let Some(remaining) = bucket["remaining_count"].as_f64() {
                ensure!(remaining >= 0.0, "invalid remaining quota count");
                item.remaining = Some(remaining);
                item.unit = Some("requests".into());
            }
            if item.percent.is_some() || item.remaining.is_some() {
                metrics.push(item);
            }
        }
    }
    Ok(metrics)
}

fn label(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    (!text.trim().is_empty()
        && text.len() <= 96
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " ()_:.+-".contains(c)))
    .then_some(text)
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
