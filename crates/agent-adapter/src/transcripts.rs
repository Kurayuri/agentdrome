//! The adapter owns the correspondence between managed directories and local
//! selections. These are historical configuration facts, never proof of login.
use crate::provider::Provider;
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

const INDEX: &str = "transcript-bindings";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    since: i64,
    account_ref: String,
    provider_ref: Option<String>,
    provider_revision: Option<u64>,
    alias: Option<String>,
}

impl Binding {
    fn new(account: &str, provider: Option<&Provider>, alias: Option<&str>) -> Self {
        Self {
            since: chrono::Utc::now().timestamp(),
            account_ref: account.to_owned(),
            provider_ref: provider.map(|p| p.id.clone()),
            provider_revision: provider.map(|p| p.revision),
            alias: alias.map(str::to_owned),
        }
    }

    /// Immutable by selection, not by mutable name or current login. Launching
    /// another time must not move the first known date of an old binding.
    fn revision(&self, profile: &str) -> Result<String> {
        let fields = (
            profile,
            &self.account_ref,
            &self.provider_ref,
            self.provider_revision,
            &self.alias,
        );
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&fields)?)
        ))
    }

    fn record(&self, data: &Path, profile: &str) -> Result<()> {
        let dir = data.join(INDEX);
        ensure_private_dir(&dir)?;
        let path = dir.join(format!("{}.json", self.revision(profile)?));
        if !path.try_exists()? {
            atomic_json(&path, &(profile, self))?;
        }
        Ok(())
    }
}

/// Cache the selected launch target outside the application's profile. In
/// particular, do not create an OAuth profile or inspect its credentials.
pub fn launch(data: &Path, plan: Value, provider: Option<&Provider>) -> Result<Value> {
    let home = Path::new(plan["home"].as_str().context("missing managed home")?);
    let profile = home
        .file_name()
        .and_then(|p| p.to_str())
        .context("invalid managed home")?;
    ensure!(home.parent() == Some(data), "invalid profile location");
    let account = provider
        .map(|p| p.account_id.as_str())
        .or_else(|| plan["account_id"].as_str())
        .context("missing selected account")?;
    Binding::new(account, provider, None)
        .record(data, profile)
        .context("cannot record the managed profile selection")?;
    Ok(plan)
}

/// A default Codex home is shared. Only an explicit provider alias in the
/// corresponding session can link it to a verified configuration write.
pub fn route(data: &Path, provider: &Provider, alias: &str) -> Result<()> {
    Binding::new(&provider.account_id, Some(provider), Some(alias)).record(data, "")
}

type History = BTreeMap<String, Vec<Value>>;

fn history(data: &Path, app: &str) -> Result<History> {
    let mut entries = History::new();
    let dir = data.join(INDEX);
    if !dir.try_exists()? {
        return Ok(entries);
    }
    ensure!(dir.is_dir() && !dir.is_symlink(), "invalid selection index");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let (key, binding): (String, Binding) = serde_json::from_slice(&read_owned(&path, 4096)?)?;
        let revision = binding.revision(&key)?;
        ensure!(
            path.file_stem().and_then(|s| s.to_str()) == Some(&revision)
                && (profile(&key, app) && binding.alias.is_none()
                    || key.is_empty() && app == "codex" && binding.alias.is_some()),
            "inconsistent selection index"
        );
        let mut item = json!(binding);
        item["config_revision"] = json!(revision);
        item["evidence"] = json!("selected");
        entries.entry(key).or_default().push(item);
    }
    for bindings in entries.values_mut() {
        bindings.sort_by(|a, b| {
            a["config_revision"]
                .as_str()
                .cmp(&b["config_revision"].as_str())
        });
    }
    Ok(entries)
}

fn profile(name: &str, app: &str) -> bool {
    let hash = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit());
    if let Some(id) = name.strip_prefix("account-") {
        return hash(id, 64);
    }
    // Gemini API profiles also have an independent home for each revision.
    app == "agy"
        && name
            .strip_prefix("profile-")
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(id, revision)| hash(id, 24) && revision.parse::<u64>().is_ok())
}

pub fn list(data: &Path, app: &str) -> Result<Value> {
    ensure!(matches!(app, "codex" | "agy"), "unsupported application");
    let (mut entries, deferred) = match history(data, app) {
        Ok(history) => (history, 0),
        // A corrupt or partial index must not hide valid log directories or
        // let a remaining binding win merely because its rival is missing.
        Err(_) => (History::new(), 1),
    };
    let mut sources = BTreeMap::new();
    for entry in fs::read_dir(data.canonicalize()?)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !profile(&entry.file_name().to_string_lossy(), app) {
            continue;
        }
        let mut root = entry.path();
        if app == "agy" {
            root.push(".gemini");
            if !root.is_dir() || root.is_symlink() {
                continue;
            }
        }
        let key = entry.file_name().to_string_lossy().into_owned();
        let source_ref = format!("{app}:managed:{:x}", Sha256::digest(key.as_bytes()));
        sources.insert(
            root.clone(),
            json!({
                "root":root, "source_ref":source_ref, "instance":"managed_cli",
                "bindings":entries.remove(&key).unwrap_or_default()
            }),
        );
    }
    let roots: Vec<_> = sources.keys().collect();
    let descriptions: Vec<_> = sources.values().collect();
    Ok(json!({"schema":2,"roots": roots,"sources":descriptions,
        "default_bindings":entries.remove("").unwrap_or_default(),"deferred":deferred}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_other_directories_and_external_links() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let temp = directory.path().canonicalize().unwrap();
        let account = temp.join(format!("account-{}", "a".repeat(64)));
        let api = temp.join(format!("profile-{}-17", "b".repeat(24)));
        fs::create_dir_all(account.join(".gemini")).unwrap();
        fs::create_dir_all(api.join(".gemini")).unwrap();
        fs::create_dir_all(temp.join("account-backup/.gemini")).unwrap();
        symlink(&account, temp.join(format!("account-{}", "c".repeat(64)))).unwrap();
        let linked = temp.join(format!("profile-{}-18", "b".repeat(24)));
        fs::create_dir(&linked).unwrap();
        symlink(&account, linked.join(".gemini")).unwrap();
        let codex = list(&temp, "codex").unwrap();
        let agy = list(&temp, "agy").unwrap();
        assert_eq!(codex["roots"], json!([account]));
        assert_eq!(
            agy["roots"],
            json!([account.join(".gemini"), api.join(".gemini")])
        );
    }
}
