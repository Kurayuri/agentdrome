//! Passive SSH Hub inspection. Never talk to the Hub, invoke the AGY CLI,
//! unlock a keyring, open a login file, or infer identity from a slot name.
mod storage;

use super::{Hub, install};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Result, ensure};
use rustix::param::clock_ticks_per_second;
use semver::Version;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn started_at(ticks: u64) -> Option<u64> {
    let boot: u64 = fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .parse()
        .ok()?;
    boot.checked_add(ticks.checked_div(clock_ticks_per_second())?)
}

// Do not return arbitrary strings from a discovery record or directory.
fn public_version(version: &Version) -> String {
    let suffix = if version.pre.is_empty() {
        ""
    } else {
        "-prerelease"
    };
    format!(
        "{}.{}.{}{}",
        version.major, version.minor, version.patch, suffix
    )
}
fn binary_version(path: &Path) -> Option<Version> {
    let folder = path.parent()?.file_name()?.to_str()?;
    let raw = folder
        .strip_suffix("-x64")
        .or_else(|| folder.strip_suffix("-arm64"))
        .unwrap_or(folder);
    Version::parse(raw).ok()
}

fn inspect(hub: &Hub, root: &Path) -> Value {
    let mut warnings = vec![];
    let release = match install::latest(&hub.root) {
        Ok(value) => value,
        Err(_) => {
            warnings.push("install_unverified");
            None
        }
    };
    let installed = release.as_ref().map(|v| public_version(&v.version));
    let (state, running) = match hub.discover() {
        Ok(Some(running)) if running.process.alive() => ("running", Some(running)),
        Ok(None) => {
            if hub.discovery.try_exists().unwrap_or(true) {
                warnings.push("stale_discovery");
            }
            (
                if release.is_some() {
                    "stopped"
                } else {
                    "unavailable"
                },
                None,
            )
        }
        _ => {
            warnings.push("runtime_unverified");
            ("unknown", None)
        }
    };
    let mut reported = None;
    let mut binary = None;
    let mut started = None;
    let mut drift = false;
    if let Some(active) = running {
        started = started_at(active.process.start);
        reported = active
            .data
            .ls_version
            .as_deref()
            .and_then(|raw| Version::parse(raw).ok());
        binary = binary_version(&active.process.exe);
        if started.is_none() {
            warnings.push("runtime_start_unknown");
        }
        if reported.is_none() || binary.is_none() {
            warnings.push("runtime_version_unknown");
        }
        if let (Some(actual), Some(expected)) = (&reported, &binary)
            && actual.cmp_precedence(expected).is_ne()
        {
            warnings.push("reported_version_differs");
            drift = true;
        }
        if let Some(latest) = &release {
            if active.process.exe != latest.binary {
                warnings.push("selected_install_differs");
                drift = true;
            }
        } else {
            warnings.push("install_unverified");
        }
    }
    let slots = storage::inspect(root, started, &mut warnings);
    let status = if drift {
        "drift"
    } else if state == "unknown" || !warnings.is_empty() {
        "unknown"
    } else if state == "unavailable" {
        "unavailable"
    } else {
        "ok"
    };
    json!({
        "app":"agy","instance":"default","scope":"ssh_hub","status":status,
        "runtime":{"state":state,"started_at":started,
            "reported_version":reported.as_ref().map(public_version),
            "running_version":binary.as_ref().map(public_version),
            "installed_version":installed},
        "storage":slots,"identity":"unknown","warnings":warnings,
        "network":false,"inference":false
    })
}

pub(crate) fn check(call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query && call.input == json!({}),
        "default diagnostics take no parameters"
    );
    if call.instance != "default" {
        return Ok(
            json!({"app":"agy","instance":call.instance,"status":"unavailable",
            "warnings":["diagnostics_default_only"],"network":false,"inference":false}),
        );
    }
    let root = super::super::gemini_dir()?;
    ensure!(root.is_absolute(), "invalid default home");
    Ok(inspect(&Hub::local()?, &root))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_retain_no_path_build_or_prerelease_labels() {
        let version = binary_version(Path::new(
            "/temp/private/1.2.3-secret+path-x64/language_server",
        ))
        .unwrap();
        assert_eq!(public_version(&version), "1.2.3-prerelease");
        assert!(binary_version(Path::new("/foo/private/language_server")).is_none());
    }
}
