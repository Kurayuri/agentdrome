//! Portable overrides and explicitly configured directory state. An absent
//! directory means the immutable bundled seed. Never materialize that seed as
//! a user-created rate table. All restore paths are fixed by a closed enum.
use crate::{
    Policy,
    catalog::{self, Catalog, Rates},
    directory::{self, Directory},
    settings::Settings,
    storage,
};
use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility, migration};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const SCHEMA: u64 = 1;
const ACTIVE_GENERATION: &str = "pricing-generation.json";

pub(super) fn capabilities(manifest: Manifest) -> Manifest {
    manifest
        .capability(Capability::new("pricing.export","迁出费率和本地目录",Effect::Read)
            .resource("rates").visibility(Visibility::Private)
            .input(json!({"type":"object","properties":{"cursor":{"type":["string","null"]},"limit":{"type":"integer"}}})))
        .capability(Capability::new("pricing.restore","恢复计价快照",Effect::Write)
            .resource("rates").visibility(Visibility::Private)
            .input(json!({"type":"object","required":["page"],"properties":{"page":{"type":"object"}}})))
}

/// Flat 0.1.1 homes keep using their existing files until a complete restore
/// is independently verified. Switching generations is a single atomic rename.
pub(super) fn active(root: &Path) -> Result<PathBuf> {
    let pointer = root.join(ACTIVE_GENERATION);
    if !pointer.try_exists()? {
        return Ok(root.to_owned());
    }
    let name: String = serde_json::from_slice(&fs::read(pointer)?)?;
    ensure!(
        name.strip_prefix("book-")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())),
        "invalid price generation"
    );
    let selected = root.join(name);
    ensure!(
        selected.is_dir() && !selected.is_symlink(),
        "missing price generation"
    );
    Ok(selected)
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Part {
    Rules,
    Active,
    Previous,
    Staged,
}

impl Part {
    fn file(self) -> &'static str {
        match self {
            Self::Rules => "rules.json",
            Self::Active => directory::ACTIVE,
            Self::Previous => directory::PREVIOUS,
            Self::Staged => directory::STAGED,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Rate {
        key: String,
        value: Rates,
    },
    Part {
        section: Part,
        index: usize,
        chunk: String,
    },
}

fn append(rows: &mut Vec<Value>, section: Part, mut content: &str) -> Result<()> {
    let mut index = 0;
    while !content.is_empty() {
        let mut end = content.len().min(96 * 1024);
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, next) = content.split_at(end);
        rows.push(serde_json::to_value(Row::Part {
            section,
            index,
            chunk: chunk.to_owned(),
        })?);
        content = next;
        index += 1;
    }
    Ok(())
}

struct State {
    rows: Vec<Value>,
    metadata: Value,
}

impl State {
    fn read(dir: &Path, policy: Policy) -> Result<Self> {
        let rates = catalog::load(dir)?;
        catalog::validate(&rates)?;
        let settings = Settings::load(dir, policy)?;
        let [aliases, provider, tier, patterns] = settings.counts();
        let digest = storage::digest(&serde_json::to_vec(&(&rates, &settings))?);
        let with_directory = policy != Policy::Manual;
        let mut summary = json!({"implementation":policy.id(),"effective_policy":settings.effective(policy).id(),
            "rate_version":digest,"manual_rates":rates.len(),"aliases":aliases,"provider_factors":provider,
            "tier_factors":tier,"patterns":patterns,"uses_directory":with_directory});
        let mut required = vec!["manual-v1".to_owned()];
        let mut supports = required.clone();
        let seed = format!("seed-{}", directory::SEED_VERSION);
        if with_directory {
            supports.extend([
                "directory-v1".to_owned(),
                "rules-v1".to_owned(),
                seed.clone(),
            ]);
            summary["catalog_version"] = json!(directory::SEED_VERSION);
        }
        if policy == Policy::Rules {
            supports.push("patterns-v1".into());
        }
        let mut rows: Vec<_> = rates
            .into_iter()
            .map(|(key, value)| serde_json::to_value(Row::Rate { key, value }))
            .collect::<Result<_, _>>()?;
        if aliases + provider + tier + patterns > 0 {
            ensure!(
                with_directory,
                "manual pricing cannot store directory rules"
            );
            required.push("rules-v1".into());
            if patterns > 0 {
                required.push("patterns-v1".into());
            }
            append(&mut rows, Part::Rules, &serde_json::to_string(&settings)?)?;
        }
        let mut cached = false;
        for (section, key) in [
            (Part::Active, "catalog_version"),
            (Part::Previous, "previous_version"),
            (Part::Staged, "staged_version"),
        ] {
            let file = dir.join(section.file());
            if !file.try_exists()? {
                continue;
            }
            ensure!(
                with_directory,
                "manual pricing cannot store a local catalog"
            );
            // A broken cache normally falls back for quoting. A transfer must
            // preserve every configured version or reject the entire snapshot.
            let catalog = Directory::read(&file)?;
            summary[key] = json!(catalog.version());
            append(&mut rows, section, &catalog.portable()?)?;
            cached = true;
        }
        if cached {
            required.extend(["directory-v1".to_owned(), seed]);
        }
        let metadata = json!({"required":required,"supports":supports,"summary":summary});
        Ok(Self { rows, metadata })
    }

    fn stamp(&self) -> Result<String> {
        migration::snapshot(SCHEMA, &self.rows)
    }
}

fn write_generation(dir: &Path, policy: Policy, rows: &[Value]) -> Result<()> {
    let mut rates = Catalog::new();
    let mut documents = BTreeMap::<Part, (usize, String)>::new();
    for row in rows {
        match serde_json::from_value(row.clone())? {
            Row::Rate { key, value } => {
                ensure!(rates.insert(key, value).is_none(), "duplicate rate")
            }
            Row::Part {
                section,
                index,
                chunk,
            } => {
                ensure!(
                    policy != Policy::Manual,
                    "destination cannot represent directory state"
                );
                let (next, text) = documents.entry(section).or_default();
                ensure!(
                    index == *next && !chunk.is_empty() && chunk.len() <= 96 * 1024,
                    "invalid price segment"
                );
                text.push_str(&chunk);
                *next += 1;
            }
        }
    }
    catalog::validate(&rates)?;
    catalog::persist(dir, &rates)?;
    for (section, (_, text)) in documents {
        match section {
            Part::Rules => {
                let settings: Settings = serde_json::from_str(&text)?;
                settings.validate(policy)?;
                storage::store(dir, section.file(), &settings)?;
            }
            _ => Directory::decode(text.as_bytes())?.store(dir, section.file())?,
        }
    }
    Ok(())
}

fn publish(root: &Path, policy: Policy, rows: &[Value]) -> Result<String> {
    let stage = tempfile::Builder::new().prefix("book-").tempdir_in(root)?;
    write_generation(stage.path(), policy, rows)?;
    let stored = State::read(stage.path(), policy)?;
    ensure!(
        stored.rows == rows,
        "restored price data differs from input"
    );
    let name = stage
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid generation name")?
        .to_owned();
    let _generation = stage.keep();
    storage::store(root, ACTIVE_GENERATION, &name)?;
    State::read(&active(root)?, policy)?.stamp()
}

pub(super) fn export(dir: &Path, policy: Policy, call: &Call) -> Result<Value> {
    ensure!(call.phase == Phase::Query, "read only");
    let state = State::read(dir, policy)?;
    let mut page = migration::export(SCHEMA, &state.rows, &call.input)?;
    if page["offset"] == 0 {
        page["migration"] = state.metadata;
    }
    Ok(page)
}

pub(super) fn restore(root: &Path, policy: Policy, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Apply,
        "migration requires confirmed transfer"
    );
    let _lock = storage::lock(root, call)?;
    let before = State::read(&active(root)?, policy)?.stamp()?;
    migration::restore(
        &root.join("transfer"),
        SCHEMA,
        &before,
        &call.input["page"],
        |rows| publish(root, policy, rows),
    )
}
