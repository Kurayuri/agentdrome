//! The adapter owns the correspondence between managed directories and local
//! selections. These are historical configuration facts, never proof of login.
use crate::{managed, profile::Native, provider::Provider, spec};
use agentdrome_native_spec::Api;
use agentdrome_platform::files::{atomic_json, ensure_private_dir, read_owned};
use agentdrome_plugin_sdk::Context;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};
use uuid::Uuid;

pub(crate) const INDEX: &str = "transcript-bindings";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    since: i64,
    account_ref: String,
    provider_ref: Option<String>,
    provider_revision: Option<u64>,
    alias: Option<String>,
    #[serde(
        default,
        deserialize_with = "instance_ref",
        skip_serializing_if = "Option::is_none"
    )]
    instance_ref: Option<Uuid>,
}

// This field is new. Unlike legacy account IDs its spelling is unambiguous
// in the index, in migration rows and in transcript descriptors.
fn instance_ref<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Uuid>, D::Error> {
    let raw = String::deserialize(d)?;
    Uuid::parse_str(&raw)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == raw)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("无效的历史实例引用"))
}

impl Binding {
    fn new(account: &str, provider: Option<&Provider>, alias: Option<&str>) -> Self {
        Self {
            since: chrono::Utc::now().timestamp(),
            account_ref: account.to_owned(),
            provider_ref: provider.map(|p| p.id.clone()),
            provider_revision: provider.map(|p| p.revision),
            alias: alias.map(str::to_owned),
            instance_ref: None,
        }
    }

    /// Immutable by selection, not by mutable name or current login. Launching
    /// another time must not move the first known date of an old binding.
    fn revision(&self, profile: &str) -> Result<String> {
        // Keep the exact historical five-element encoding for unnamed launches.
        // Names, project paths, options and edit revisions are mutable.
        let mut fields = vec![
            json!(profile),
            json!(self.account_ref),
            json!(self.provider_ref),
            json!(self.provider_revision),
            json!(self.alias),
        ];
        if let Some(id) = self.instance_ref {
            fields.push(json!(id));
        }
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&fields)?)
        ))
    }
}

/// Cache the selected launch target outside the application's profile. In
/// particular, do not create an OAuth profile or inspect its credentials.
pub fn launch(ctx: &Context, app: &str, plan: Value, provider: Option<&Provider>) -> Result<Value> {
    ensure!(
        plan.get("instance_id").is_none() && plan.get("instance_ref").is_none(),
        "请使用已保存的实例启动"
    );
    record_launch(ctx, app, &plan, provider, None)?;
    Ok(plan)
}

/// Only the instance handler has resolved the saved selection, validated
/// its settings and looked up its local native account.
pub(crate) fn named(ctx: &Context, app: &str, profile: &Native, id: Uuid) -> Result<Value> {
    let mut plan = profile.launch();
    record_launch(ctx, app, &plan, None, Some(id))?;
    plan["instance_id"] = json!(id);
    Ok(plan)
}

fn record_launch(
    ctx: &Context,
    app: &str,
    plan: &Value,
    provider: Option<&Provider>,
    instance: Option<Uuid>,
) -> Result<()> {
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
    let mut binding = Binding::new(account, provider, None);
    binding.instance_ref = instance;
    Source(profile.to_owned(), binding)
        .record(&managed::state(ctx.data_dir())?, app)
        .context("cannot record the managed profile selection")
}

/// A default helper profile is shared. Only an explicit provider alias in the
/// corresponding session can link it to a verified configuration write.
pub fn route(data: &Path, provider: &Provider, alias: &str) -> Result<()> {
    Source(
        String::new(),
        Binding::new(&provider.account_id, Some(provider), Some(alias)),
    )
    .record(&managed::state(data)?, &provider.app)
}

type History = BTreeMap<String, Vec<Value>>;

#[derive(Serialize, Deserialize)]
pub(crate) struct Source(String, Binding);

impl Source {
    pub(crate) fn has_instance(&self) -> bool {
        self.1.instance_ref.is_some()
    }

    fn validate_index(&self, app: &str) -> Result<()> {
        if self.has_instance() {
            return self.validate(app);
        }
        // Older local providers may use opaque IDs. Preserve their local
        // lookup rules. A handover still validates all historical rows.
        ensure!(
            profile(&self.0, app) && self.1.alias.is_none()
                || self.0.is_empty()
                    && spec(app)?.direct == Some(Api::ResponsesHelper)
                    && self.1.alias.is_some(),
            "inconsistent selection index"
        );
        Ok(())
    }

    fn record(&self, data: &Path, app: &str) -> Result<()> {
        self.validate_index(app)?;
        let dir = data.join(INDEX);
        ensure_private_dir(&dir)?;
        let revision = self.revision()?;
        let path = dir.join(format!("{revision}.json"));
        ensure!(!path.is_symlink(), "invalid selection index");
        if path.try_exists()? {
            // Keep the first selection time across launches and handovers.
            let old: Self = serde_json::from_slice(&read_owned(&path, 4096)?)?;
            old.validate_index(app)?;
            ensure!(old.revision()? == revision, "inconsistent selection index");
        } else {
            atomic_json(&path, self)?;
        }
        Ok(())
    }

    pub(crate) fn revision(&self) -> Result<String> {
        self.1.revision(&self.0)
    }

    /// A transfer must preserve the original derivation, not just a hash
    /// consistent with an arbitrary directory supplied in the snapshot.
    pub(crate) fn validate(&self, app: &str) -> Result<()> {
        let direct = spec(app)?.direct;
        let Self(key, b) = self;
        let valid_provider = match (&b.provider_ref, b.provider_revision) {
            (Some(id), Some(1..)) => Uuid::parse_str(id).is_ok(),
            (None, None) => true,
            _ => false,
        };
        let account = Uuid::parse_str(&b.account_ref).context("受管目录账号引用无效")?;
        ensure!(b.since >= 0 && valid_provider, "受管目录索引引用无效");
        if let Some(id) = b.instance_ref {
            ensure!(
                !id.is_nil()
                    && b.since > 0
                    && !account.is_nil()
                    && !key.is_empty()
                    && b.provider_ref.is_none()
                    && b.alias.is_none(),
                "实例引用必须来自本机账号目录"
            );
        }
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
        let source: Source = serde_json::from_slice(&read_owned(&path, 4096)?)?;
        source.validate_index(app)?;
        let revision = source.revision()?;
        ensure!(
            path.file_stem().and_then(|s| s.to_str()) == Some(&revision),
            "inconsistent selection index"
        );
        entries.insert(revision, source);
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
mod tests;
