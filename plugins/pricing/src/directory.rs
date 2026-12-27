//! An embedded seed, an independently verifiable cache and a staging area.
//! Only a confirmed refresh contacts the fixed upstream. Quoting is offline.
use crate::{
    litellm::{self, Models},
    storage,
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

const LITELLM: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const SEED: &[u8] = include_bytes!("../data/seed.json");
pub(super) const SEED_VERSION: &str =
    "0835b7747032862704342d3271fdedbc4b1b030df90614ece29e6c0a28bf926f";
const MAX_BYTES: usize = 32 * 1024 * 1024;
pub(super) const STAGED: &str = "catalog-staged.json";
pub(super) const ACTIVE: &str = "catalog.json";
pub(super) const PREVIOUS: &str = "catalog-previous.json";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[serde(rename = "seed-2026-11-19")]
    Seed,
    Upstream,
    Inline,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Active,
    Staged,
    Previous,
    Seed,
}

impl Source {
    pub fn schema() -> Value {
        json!({"type":"string","enum":["active","staged","previous","seed"],"default":"active",
            "title":"目录版本（生效、暂存、上一个、内置）"})
    }

    pub fn open(self, dir: &Path) -> Result<Directory> {
        match self {
            Self::Active => Directory::current(dir),
            Self::Staged => Directory::read(&dir.join(STAGED)).context("没有通过校验的暂存目录"),
            Self::Previous => {
                Directory::read(&dir.join(PREVIOUS)).context("没有通过校验的上一个目录")
            }
            Self::Seed => Directory::seed(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cache {
    origin: Origin,
    version: String,
    models: Models,
}

pub struct Directory {
    cache: Cache,
    warning: Option<&'static str>,
}

impl Directory {
    fn seed() -> Result<Self> {
        let models = litellm::parse(serde_json::from_slice(SEED)?)?;
        Ok(Self {
            cache: Cache {
                origin: Origin::Seed,
                version: SEED_VERSION.to_owned(),
                models,
            },
            warning: None,
        })
    }

    pub fn new(document: Value, origin: Origin) -> Result<Self> {
        let models = litellm::parse(document)?;
        let version = storage::digest(&serde_json::to_vec(&(origin, &models))?);
        Ok(Self {
            cache: Cache {
                origin,
                version,
                models,
            },
            warning: None,
        })
    }

    pub(super) fn read(file: &Path) -> Result<Self> {
        ensure!(
            file.metadata()?.len() <= (2 * MAX_BYTES) as u64,
            "oversized cache"
        );
        Self::decode(&fs::read(file)?)
    }

    pub(super) fn portable(&self) -> Result<String> {
        if self.cache.origin == Origin::Seed {
            return Ok(serde_json::to_string(&Cache {
                origin: Origin::Seed,
                version: SEED_VERSION.to_owned(),
                models: Default::default(),
            })?);
        }
        Ok(serde_json::to_string(&self.cache)?)
    }

    pub(super) fn decode(data: &[u8]) -> Result<Self> {
        ensure!(data.len() <= 2 * MAX_BYTES, "oversized cache");
        let cached: Cache = serde_json::from_slice(data)?;
        if cached.origin == Origin::Seed {
            // Never trust another copy of the immutable seed.
            ensure!(cached.version == SEED_VERSION, "unexpected seed version");
            return Self::seed();
        }
        ensure!(
            !cached.models.is_empty()
                && cached.version
                    == storage::digest(&serde_json::to_vec(&(cached.origin, &cached.models))?),
            "catalog checksum mismatch"
        );
        for (name, model) in &cached.models {
            agentdrome_metrics::text(name)?;
            model.validate()?;
        }
        Ok(Self {
            cache: cached,
            warning: None,
        })
    }

    pub(super) fn store(&self, dir: &Path, file: &str) -> Result<()> {
        storage::store_checked(dir, file, &self.cache, |candidate| {
            let verified = Self::read(candidate)?;
            ensure!(
                verified.version() == self.version(),
                "catalog changed during save"
            );
            Ok(())
        })
    }

    pub fn current(dir: &Path) -> Result<Self> {
        let active = dir.join(ACTIVE);
        if !active.try_exists()? {
            return Self::seed();
        }
        if let Ok(valid) = Self::read(&active) {
            return Ok(valid);
        }
        let mut fallback = Self::read(&dir.join(PREVIOUS)).or_else(|_| Self::seed())?;
        fallback.warning = Some("invalid_active_catalog");
        Ok(fallback)
    }

    pub fn models(&self) -> &Models {
        &self.cache.models
    }
    pub fn version(&self) -> &str {
        &self.cache.version
    }
    pub fn info(&self) -> Value {
        json!({"version":self.cache.version,"source":self.cache.origin,"models":self.models().len(),
            "warning":self.warning})
    }

    fn changes(&self, next: &Self) -> Value {
        let previous = self.models();
        let newer = next.models();
        let added = newer
            .keys()
            .filter(|name| !previous.contains_key(*name))
            .count();
        let removed = previous
            .keys()
            .filter(|name| !newer.contains_key(*name))
            .count();
        let changed = newer
            .iter()
            .filter(|(name, rates)| previous.get(*name).is_some_and(|old| old != *rates))
            .count();
        let mut samples = vec![];
        for (name, model) in newer {
            let action = match previous.get(name) {
                Some(original) if original == model => continue,
                Some(_) => "changed",
                None => "added",
            };
            samples.push(json!({"model":name,"action":action}));
            if samples.len() == 20 {
                break;
            }
        }
        for name in previous
            .keys()
            .filter(|name| !newer.contains_key(*name))
            .take(20 - samples.len())
        {
            samples.push(json!({"model":name,"action":"removed"}));
        }
        json!({"before":self.info(), "after":next.info(), "added":added, "removed":removed, "changed":changed,
            "samples":samples,"has_more":added+removed+changed>samples.len()})
    }
}

pub fn inspect(
    dir: &Path,
    input: &Value,
    settings: &crate::settings::Settings,
    rates: &crate::catalog::Catalog,
) -> Result<Value> {
    let source = input
        .get("source")
        .cloned()
        .map(serde_json::from_value::<Source>)
        .transpose()?
        .unwrap_or_default();
    let directory = source.open(dir)?;
    let mut report = directory.info();
    report["selected"] = json!(source);
    if let Some(model) = input["model"].as_str() {
        agentdrome_metrics::text(model)?;
        let override_for = |name: &str| {
            crate::catalog::key(name, None).is_some_and(|key| rates.contains_key(&key))
        };
        let exact = directory.models().contains_key(model);
        let (resolved, rule) = settings.resolve(model, exact || override_for(model));
        let price = directory.models().get(resolved);
        let manual = override_for(resolved);
        report["support"] = json!({"requested":model,"rule":rule,"model":resolved,"exact_match":exact,
            "catalog_match":price.is_some(),"manual_override":manual,"standard_available":manual||price.is_some(),
            "message":if manual||price.is_some() {"基础费率可用。具体档位和缓存费用请用同一版本试算。"}
                else {"未找到基础费率。若配置了单独的档位价，可通过试算检查该档位。"}});
        report["model"] = json!(model);
        report["model_prices"] = json!(directory.models().get(model));
        report["units"] = json!(
            "美元 / 百万 Token。数组顺序为未缓存输入、输出、缓存读、缓存写。正阈值仅在上下文严格超出该值时生效。"
        );
    }
    for (file, key) in [(STAGED, "staged"), (PREVIOUS, "previous")] {
        if dir.join(file).try_exists()? {
            report[key] = Directory::read(&dir.join(file))
                .map(|d| d.info())
                .unwrap_or_else(|_| json!({"error":"invalid_cache"}));
        }
    }
    Ok(report)
}

pub fn update(dir: &Path, call: &Call) -> Result<Value> {
    let _lock = storage::lock(dir, call)?;
    let before = Directory::current(dir)?;
    let next = match (call.input["source"].as_str(), call.input.get("models")) {
        (Some("inline") | None, Some(models)) => Directory::new(models.clone(), Origin::Inline)?,
        (Some("staged") | None, None) => Source::Staged.open(dir)?,
        (Some("previous"), None) => Source::Previous.open(dir)?,
        (Some("seed"), None) => Source::Seed.open(dir)?,
        _ => anyhow::bail!("select a single catalog source"),
    };
    let mut change = before.changes(&next);
    change["message"] = json!("替换整份目录。手工覆盖、别名和已有金额保留。");
    if storage::confirmed(call, &change)?
        && (before.version() != next.version() || before.warning.is_some())
    {
        before.store(dir, PREVIOUS)?;
        next.store(dir, ACTIVE)?;
    }
    Ok(change)
}

async fn download() -> Result<Value> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(25))
        .build()?;
    let mut res = client.get(LITELLM).send().await?;
    ensure!(
        res.status().is_success() && res.content_length().unwrap_or(0) <= MAX_BYTES as u64,
        "invalid catalog response"
    );
    let mut body = vec![];
    while let Some(bytes) = res.chunk().await? {
        ensure!(
            body.len() + bytes.len() <= MAX_BYTES,
            "catalog exceeds size limit"
        );
        body.extend_from_slice(&bytes);
    }
    Ok(serde_json::from_slice(&body)?)
}

pub fn refresh(dir: &Path, call: &Call) -> Result<Value> {
    stage(dir, call, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(download())
    })
}

fn stage(dir: &Path, call: &Call, fetch: impl FnOnce() -> Result<Value>) -> Result<Value> {
    let _lock = storage::lock(dir, call)?;
    let current = Directory::current(dir)?;
    let preview = json!({"network":true, "source":LITELLM, "before":current.info(),
        "message":"访问 LiteLLM 公共目录，验证并替换候选缓存。当前目录保持不变，需再预览并确认启用。"});
    if !storage::confirmed(call, &preview)? {
        return Ok(preview);
    }
    let result = fetch().and_then(|doc| Directory::new(doc, Origin::Upstream));
    let Ok(next) = result else {
        return Ok(
            json!({"status":"failed","error":"refresh_failed","active":current.info(),
            "staged_retained":dir.join(STAGED).try_exists()?,
            "message":"下载或校验失败，继续使用原目录。若已有暂存版本，该版本来自上次成功下载。"}),
        );
    };
    next.store(dir, STAGED)?;
    Ok(current.changes(&next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_plugin_sdk::Phase;

    #[test]
    fn bundled_seed_retains_its_declared_version() {
        assert_eq!(storage::digest(SEED), SEED_VERSION);
        let seed = Directory::seed().unwrap();
        assert_eq!(seed.models().len(), 4472);
        assert!(
            seed.models()["gpt-6.2-sol"]
                .select("ultrafast", 0)
                .is_some()
        );
    }

    #[test]
    fn preview_never_fetches_and_failed_update_keeps_last_good_cache() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let doc = json!({"dev":{"litellm_provider":"p","input_cost_per_token":1,"output_cost_per_token":2}});
        let selected = Directory::new(doc, Origin::Inline).unwrap();
        storage::store(dir, ACTIVE, &selected.cache).unwrap();
        let previous = fs::read(dir.join(ACTIVE)).unwrap();
        let mut call: Call =
            serde_json::from_value(json!({"node":"a","app":"","instance":"default",
            "capability":"litellm.refresh","phase":"preview","input":{}}))
            .unwrap();
        call.preview = Some(stage(dir, &call, || panic!("no preview fetch")).unwrap());
        call.phase = Phase::Apply;
        assert_eq!(
            stage(dir, &call, || anyhow::bail!("offline")).unwrap()["status"],
            "failed"
        );
        assert_eq!(
            stage(dir, &call, || Ok(json!({}))).unwrap()["status"],
            "failed"
        );
        assert!(!dir.join(STAGED).exists());
        assert_eq!(fs::read(dir.join(ACTIVE)).unwrap(), previous);
        stage(dir,&call,|| Ok(json!({"new":{"litellm_provider":"p","input_cost_per_token":0,"output_cost_per_token":2}}))).unwrap();
        call.phase = Phase::Preview;
        call.capability = "litellm.update".into();
        call.preview = Some(update(dir, &call).unwrap());
        assert_eq!(fs::read(dir.join(ACTIVE)).unwrap(), previous);
        call.phase = Phase::Apply;
        update(dir, &call).unwrap();
        assert!(
            Directory::current(dir)
                .unwrap()
                .models()
                .contains_key("new")
        );
        assert!(update(dir, &call).is_err());
        let mut corrupted: Value =
            serde_json::from_slice(&fs::read(dir.join(ACTIVE)).unwrap()).unwrap();
        corrupted["version"] = json!("stale");
        fs::write(dir.join(ACTIVE), corrupted.to_string()).unwrap();
        let recovered = Directory::current(dir).unwrap();
        assert_eq!(selected.version(), recovered.version());
        assert!(recovered.warning.is_some());
    }
}
