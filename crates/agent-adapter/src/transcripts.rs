//! The adapter owns the correspondence between managed directories and local
//! selections. These are historical configuration facts, never proof of login.
use crate::{managed, provider::Provider, spec};
use agentdrome_native_spec::Api;
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_plugin_sdk::Context;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

pub(crate) const INDEX: &str = "transcript-bindings";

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
pub fn launch(ctx: &Context, app: &str, plan: Value, provider: Option<&Provider>) -> Result<Value> {
    let home = Path::new(plan["home"].as_str().context("missing managed home")?);
    let profile = home
        .file_name()
        .and_then(|p| p.to_str())
        .context("invalid managed home")?;
    let root = managed::profiles(ctx, app)?;
    ensure!(home.parent() == Some(&root), "invalid profile location");
    let account = provider
        .map(|p| p.account_id.as_str())
        .or_else(|| plan["account_id"].as_str())
        .context("missing selected account")?;
    Binding::new(account, provider, None)
        .record(&managed::state(ctx.data_dir())?, profile)
        .context("cannot record the managed profile selection")?;
    Ok(plan)
}

/// A default helper profile is shared. Only an explicit provider alias in the
/// corresponding session can link it to a verified configuration write.
pub fn route(data: &Path, provider: &Provider, alias: &str) -> Result<()> {
    Binding::new(&provider.account_id, Some(provider), Some(alias))
        .record(&managed::state(data)?, "")
}

type History = BTreeMap<String, Vec<Value>>;

#[derive(Serialize, Deserialize)]
pub(crate) struct Source(String, Binding);

impl Source {
    pub(crate) fn revision(&self) -> Result<String> {
        self.1.revision(&self.0)
    }

    /// A transfer must preserve the original derivation, not just a hash
    /// consistent with an arbitrary directory supplied in the snapshot.
    pub(crate) fn validate(&self, app: &str) -> Result<()> {
        let direct = spec(app)?.direct;
        let Self(key, b) = self;
        let valid_provider = match (&b.provider_ref, b.provider_revision) {
            (Some(id), Some(1..)) => uuid::Uuid::parse_str(id).is_ok(),
            (None, None) => true,
            _ => false,
        };
        ensure!(
            uuid::Uuid::parse_str(&b.account_ref).is_ok() && b.since >= 0 && valid_provider,
            "受管目录索引引用无效"
        );
        let hash = |s: &str| format!("{:x}", Sha256::digest(s.as_bytes()));
        let provider = b.provider_ref.as_deref().map(hash);
        let valid = if key.is_empty() {
            direct == Some(Api::ResponsesHelper)
                && provider.is_some_and(|id| {
                    b.alias.as_ref() == Some(&format!("agentdrome_{}", &id[..20]))
                })
        } else {
            b.alias.is_none()
                && (*key == format!("account-{}", hash(&b.account_ref))
                    || direct == Some(Api::GeminiEnvironment)
                        && provider
                            .zip(b.provider_revision)
                            .is_some_and(|(id, revision)| {
                                *key == format!("profile-{}-{revision}", &id[..24])
                            }))
        };
        ensure!(valid, "受管目录与历史选择不匹配");
        Ok(())
    }
}

pub(crate) fn sources(data: &Path, app: &str) -> Result<Vec<Source>> {
    let aliases = spec(app)?.direct == Some(Api::ResponsesHelper);
    let mut entries = BTreeMap::new();
    let dir = data.join(INDEX);
    ensure!(!dir.is_symlink(), "invalid selection index");
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    ensure!(dir.is_dir() && !dir.is_symlink(), "invalid selection index");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let Source(key, binding) = serde_json::from_slice(&read_owned(&path, 4096)?)?;
        let revision = binding.revision(&key)?;
        ensure!(
            path.file_stem().and_then(|s| s.to_str()) == Some(&revision)
                && (profile(&key, app) && binding.alias.is_none()
                    || key.is_empty() && aliases && binding.alias.is_some()),
            "inconsistent selection index"
        );
        entries.insert(revision, Source(key, binding));
    }
    Ok(entries.into_values().collect())
}

fn history(data: &Path, app: &str) -> Result<History> {
    let mut entries = History::new();
    for Source(key, binding) in sources(data, app)? {
        let revision = binding.revision(&key)?;
        let mut item = json!(binding);
        item["config_revision"] = json!(revision);
        item["evidence"] = json!("selected");
        entries.entry(key).or_default().push(item);
    }
    Ok(entries)
}

pub(crate) fn profile(name: &str, app: &str) -> bool {
    let Ok(adapter) = spec(app) else {
        return false;
    };
    let hash = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit());
    if let Some(id) = name.strip_prefix("account-") {
        return hash(id, 64);
    }
    // Gemini API profiles also have an independent home for each revision.
    adapter.direct == Some(Api::GeminiEnvironment)
        && name
            .strip_prefix("profile-")
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(id, revision)| hash(id, 24) && revision.parse::<u64>().is_ok())
}

pub fn list(ctx: &Context, app: &str) -> Result<Value> {
    let child = spec(app)?.transcript_subdir;
    let data = managed::profiles(ctx, app)?;
    let (mut entries, deferred) =
        match managed::state(ctx.data_dir()).and_then(|path| history(&path, app)) {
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
        if let Some(child) = child {
            root.push(child);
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
        let ctx = Context::for_test(&temp);
        let codex = list(&ctx, "codex").unwrap();
        let agy = list(&ctx, "agy").unwrap();
        assert_eq!(codex["roots"], json!([account]));
        assert_eq!(
            agy["roots"],
            json!([account.join(".gemini"), api.join(".gemini")])
        );
    }
}
