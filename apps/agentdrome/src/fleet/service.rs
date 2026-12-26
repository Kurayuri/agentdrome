//! A service observation is independent of the native agents' state. Expose
//! only the bounded public rollout projection, never the private update plan.
use agentdrome_contracts::valid_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs::Metadata, path::Path};
use uuid::Uuid;

const MAX_STORED: usize = 64;
const MAX_RECENT: usize = 16;
const MAX_TIMESTAMP: i64 = 253_402_300_799; // Last second of year 9999 UTC.

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rollout {
    id: Uuid,
    node_id: String,
    batch: String,
    action: String,
    from_version: Option<String>,
    to_version: Option<String>,
    release_sha256: String,
    status: String,
    stage: String,
    started_at: i64,
    finished_at: Option<i64>,
}

impl Rollout {
    fn valid(&self, node: &str) -> bool {
        let successful = match (self.action.as_str(), self.status.as_str()) {
            ("switch", "applied") | ("rollback", "rolled_back") => true,
            ("switch" | "rollback", "running" | "failed") => false,
            _ => return false,
        };
        self.id.get_version_num() == 4
            && self.id.get_variant() == uuid::Variant::RFC4122
            && self.node_id == node
            && valid_id(&self.batch)
            && self.release_sha256.len() == 64
            && self
                .release_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && [&self.from_version, &self.to_version]
                .into_iter()
                .flatten()
                .all(|v| super::public::version(Some(v)).is_some())
            && matches!(
                self.stage.as_str(),
                "stopping" | "stopped" | "restoring" | "starting" | "healthy"
            )
            && (!successful || self.stage == "healthy")
            && (self.status != "running" || self.stage != "healthy")
            && (0..=MAX_TIMESTAMP).contains(&self.started_at)
            && match self.finished_at {
                Some(end) => {
                    self.status != "running" && (self.started_at..=MAX_TIMESTAMP).contains(&end)
                }
                None => self.status == "running",
            }
    }
}

fn valid(rows: &[Rollout], node: &str) -> bool {
    let mut ids = BTreeSet::new();
    valid_id(node) && rows.iter().all(|row| row.valid(node) && ids.insert(row.id))
}

#[cfg(target_os = "linux")]
fn read(path: &Path, before: &Metadata) -> Option<Vec<u8>> {
    use agentdrome_platform::files::read_owned;
    use std::os::unix::fs::MetadataExt;

    const MAX_BYTES: usize = 256 * 1024;
    if !before.is_file()
        || before.nlink() != 1
        || before.mode() & 0o7777 != 0o600
        || before.len() > MAX_BYTES as u64
    {
        return None;
    }
    // read_owned checks the effective UID on the opened file, rejects
    // symlinks and bounds reads even if the file grows after the stat.
    let bytes = read_owned(path, MAX_BYTES).ok()?;
    let after = path.symlink_metadata().ok()?;
    (before.dev() == after.dev()
        && before.ino() == after.ino()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
        && before.len() == bytes.len() as u64)
        .then_some(bytes)
}

#[cfg(not(target_os = "linux"))]
fn read(_: &Path, _: &Metadata) -> Option<Vec<u8>> {
    // Rollouts are Linux-only. Never assume a file on another platform is
    // private when this host has no validated reader for it.
    None
}

fn history(home: &Path, node: &str) -> Option<Vec<Rollout>> {
    let path = home.join("rollouts.json");
    let before = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(vec![]),
        Err(_) => return None,
    };
    let bytes = read(&path, &before)?;
    // Deserialize the original bytes first to reject duplicate object keys.
    // Compare the shape too: serde also accepts positional structs and
    // otherwise treats absent nullable fields as an explicit null.
    let rows: Vec<Rollout> = serde_json::from_slice(&bytes).ok()?;
    if rows.len() > MAX_STORED
        || !valid(&rows, node)
        || serde_json::from_slice::<Value>(&bytes).ok()? != json!(rows)
    {
        return None;
    }
    Some(rows.into_iter().rev().take(MAX_RECENT).collect())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    mode: String,
    uptime_seconds: u64,
    history_status: String,
    rollouts: Vec<Rollout>,
}

pub(crate) fn current(home: &Path, node: &str, serving: bool, uptime_seconds: u64) -> Value {
    let records = history(home, node);
    json!(Summary {
        mode: if serving { "serving" } else { "one_shot" }.into(),
        uptime_seconds,
        history_status: if records.is_some() {
            "ok"
        } else {
            "unavailable"
        }
        .into(),
        rollouts: records.unwrap_or_default(),
    })
}

/// The same whitelist applies to incoming peer snapshots and offline caches.
/// Never turn an unknown or malformed report into a claim of good health.
pub(crate) fn checked(node: &str, raw: &Value) -> Option<Value> {
    if raw["rollouts"].as_array()?.len() > MAX_RECENT {
        return None;
    }
    let view = Summary::deserialize(raw).ok()?;
    if !matches!(view.mode.as_str(), "serving" | "one_shot")
        || view.uptime_seconds > (1_u64 << 53) - 1
        || !matches!(view.history_status.as_str(), "ok" | "unavailable")
        || (view.history_status == "unavailable" && !view.rollouts.is_empty())
        || !valid(&view.rollouts, node)
    {
        return None;
    }
    let safe = json!(view);
    (safe == *raw).then_some(safe)
}

#[cfg(test)]
mod tests;
