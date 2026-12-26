//! Compare the four shared TUI flags in the default home. Only the expected
//! names, boolean values and version metadata leave the adapter, never arbitrary CLI or
//! app-server output. A broken page invalidates the entire runtime sample.
pub(super) mod align;

use super::{daemon::Daemon, rpc::Rpc};
use agentdrome_platform::{command::run, files::home};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
    time::{Duration, Instant},
};

const FLAGS: [&str; 4] = [
    "api_key_model_discovery",
    "auth_elicitation",
    "code_mode_host",
    "mcp_oauth_refresh_coordination",
];
type Features = BTreeMap<String, bool>;

fn valid_home() -> bool {
    env::var_os("AGENTDROME_CODEX_HOME")
        .or_else(|| env::var_os("CODEX_HOME"))
        .is_none_or(|p| Path::new(&p).is_absolute())
}

fn version(raw: Option<String>) -> Option<String> {
    let parsed = semver::Version::parse(raw?.trim_start_matches('v')).ok()?;
    (parsed.pre.is_empty() && parsed.build.is_empty()).then(|| parsed.to_string())
}

/// Fingerprint only the four effective settings. Neither configuration files
/// nor unrelated feature names or environment values enter this revision.
fn revision(features: &Features) -> String {
    let mut digest = Sha256::new();
    for key in FLAGS {
        digest.update(key);
        digest.update([features.get(key).copied().map_or(2, u8::from)]);
    }
    format!("{:x}", digest.finalize())
}

fn local(bin: &Path) -> Result<Features> {
    let output = run(
        Daemon::command(bin)
            .current_dir(home()?)
            .env("NO_COLOR", "1")
            .args(["features", "list"]),
        Duration::from_secs(5),
    )?;
    ensure!(output.status.success(), "cannot query local features");
    parse(&output.stdout)
}

fn parse(output: &[u8]) -> Result<Features> {
    let mut features = Features::new();
    for line in std::str::from_utf8(output)?.lines() {
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        if !FLAGS.contains(&name) {
            continue;
        }
        let enabled = fields
            .next_back()
            .context("missing feature value")?
            .parse::<bool>()?;
        ensure!(
            fields.next().is_some() && features.insert(name.to_owned(), enabled).is_none(),
            "invalid feature list"
        );
    }
    ensure!(!features.is_empty(), "no shared feature");
    Ok(features)
}

fn remote(client: &mut impl Rpc) -> Result<Features> {
    list(client, None)
}

fn list(client: &mut impl Rpc, changing: Option<&str>) -> Result<Features> {
    let mut features = Features::new();
    let mut cursor = None::<String>;
    let mut seen = BTreeSet::new();
    let start = Instant::now();
    for _ in 0..100 {
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "feature query timed out"
        );
        let page = client.request(
            "experimentalFeature/list",
            json!({"cursor":cursor,"limit":100}),
        )?;
        let rows = page["data"].as_array().context("missing feature list")?;
        ensure!(rows.len() <= 100, "oversized feature page");
        for item in rows {
            let name = item["name"].as_str().context("invalid feature name")?;
            let value = item["enabled"].as_bool().context("invalid feature value")?;
            if changing == Some(name) {
                ensure!(
                    matches!(
                        item["stage"].as_str(),
                        Some("stable" | "beta" | "underDevelopment")
                    ) && item["defaultEnabled"].is_boolean(),
                    "feature is unavailable for changes"
                );
            }
            if FLAGS.contains(&name) {
                ensure!(
                    features.insert(name.into(), value).is_none(),
                    "duplicate feature"
                );
            }
        }
        if page["nextCursor"].is_null() {
            return Ok(features);
        }
        let next = page["nextCursor"].as_str().context("invalid cursor")?;
        ensure!(
            !next.is_empty() && next.len() <= 4096 && seen.insert(next.to_string()),
            "invalid feature pagination"
        );
        cursor = Some(next.to_owned());
    }
    anyhow::bail!("too many feature pages")
}

fn compare(config: Option<Features>, runtime: Option<Features>, warnings: Vec<&str>) -> Value {
    let mut missing = 0;
    let mut differences = 0;
    let rows = FLAGS.map(|name| {
        let expected = config.as_ref().and_then(|v| v.get(name));
        let actual = runtime.as_ref().and_then(|v| v.get(name));
        let status = match (expected, actual) {
            (Some(a), Some(b)) if a == b => "match",
            (Some(_), Some(_)) => {
                differences += 1;
                "mismatch"
            }
            _ => {
                missing += 1;
                "missing"
            }
        };
        json!({"name":name,"config":expected,"daemon":actual,"status":status})
    });
    let status = if config.is_none() && runtime.is_none() {
        "unavailable"
    } else if missing > 0 {
        "unknown"
    } else if differences > 0 {
        "drift"
    } else {
        "ok"
    };
    json!({"app":"codex","instance":"default","scope":"tui_shared_features","status":status,
        "features":rows,"differences":differences,"missing":missing,
        "warnings":warnings,"network":false,"inference":false})
}

pub(super) fn check(call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query && call.input == json!({}),
        "default diagnostics take no parameters"
    );
    if call.instance != "default" {
        return Ok(
            json!({"app":"codex","instance":call.instance,"status":"unavailable",
            "warnings":["diagnostics_default_only"],"network":false,"inference":false}),
        );
    }
    let daemon = Daemon::installed();
    let Some(bin) = daemon.0.as_deref() else {
        return Ok(compare(None, None, vec!["cli_unavailable"]));
    };
    if !valid_home() {
        return Ok(compare(None, None, vec!["invalid_home"]));
    }
    let config = local(bin).ok();
    let mut warnings = vec![];
    if config.is_none() {
        warnings.push("config_features_unavailable");
    }
    let mut daemon_version = None;
    let runtime = match daemon.connect() {
        Ok((mut client, raw)) => {
            daemon_version = version(raw);
            remote(&mut client)
                .map_err(|_| warnings.push("daemon_features_unavailable"))
                .ok()
        }
        Err(_) => {
            warnings.push("daemon_unavailable");
            None
        }
    };
    let config_revision = config.as_ref().map(revision);
    let runtime_revision = runtime.as_ref().map(revision);
    let mut report = compare(config, runtime, warnings);
    report["daemon_version"] = json!(daemon_version);
    report["config_revision"] = json!(config_revision);
    report["runtime_revision"] = json!(runtime_revision);
    Ok(report)
}

#[cfg(test)]
mod tests;
