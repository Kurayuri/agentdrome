//! The 0.1.1 manual rate format also serves as a portable set of overrides.
use crate::storage;
use agentdrome_metrics::{money, text};
use agentdrome_plugin_sdk::Call;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rates {
    pub input: String,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<String>,
}

pub type Catalog = BTreeMap<String, Rates>;

pub fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["model","input","output"],
    "properties":{
        "model":{"type":"string","title":"模型","minLength":1},
        "tier":{"type":"string","title":"服务档位（默认档位留空）"},
        "input":{"type":"string","title":"未缓存输入（美元 / 百万 Token）"},
        "output":{"type":"string","title":"输出（美元 / 百万 Token）"},
        "cache_read":{"type":"string","title":"缓存读取（美元 / 百万 Token）"},
        "cache_write":{"type":"string","title":"缓存写入（美元 / 百万 Token）"}
    }})
}

// A single @ separates the tier. Double literal @s only in the model so
// existing plain model and model@tier keys retain their original spelling.
pub fn key(model: &str, tier: Option<&str>) -> Option<String> {
    let model = model.replace('@', "@@");
    match tier {
        None | Some("" | "default" | "standard" | "auto") => Some(model),
        Some(tier) if tier.contains('@') => None,
        Some(tier) => Some(format!("{model}@{tier}")),
    }
}

pub fn load(dir: &Path) -> Result<Catalog> {
    match fs::read(dir.join("rates.json")) {
        Ok(data) => serde_json::from_slice(&data).context("invalid pricing catalog"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Catalog::new()),
        Err(e) => Err(e.into()),
    }
}

fn unit(value: &str) -> Result<String> {
    let price = money(value.trim())?;
    ensure!(price.scale() <= 12, "price exceeds supported precision");
    Ok(price.to_string())
}

pub fn validate(rates: &Catalog) -> Result<()> {
    for (key, row) in rates {
        // Escaped model and tier names can each be 256 bytes.
        ensure!(
            !key.trim().is_empty() && key.len() <= 769 && !key.chars().any(char::is_control),
            "invalid manual rate key"
        );
        for amount in [
            Some(&row.input),
            Some(&row.output),
            row.cache_read.as_ref(),
            row.cache_write.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            ensure!(amount.trim() == amount, "invalid manual rate");
            unit(amount)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    model: String,
    tier: Option<String>,
    input: String,
    output: String,
    cache_read: Option<String>,
    cache_write: Option<String>,
}

impl Edit {
    fn parse(self) -> Result<(String, Rates)> {
        let model = self.model.trim();
        text(model)?;
        let tier = self
            .tier
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty());
        if let Some(tier) = tier {
            text(tier)?;
        }
        let optional = |value: Option<String>| {
            value
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(unit)
                .transpose()
        };
        Ok((
            key(model, tier).context("tier must not contain @")?,
            Rates {
                input: unit(&self.input)?,
                output: unit(&self.output)?,
                cache_read: optional(self.cache_read)?,
                cache_write: optional(self.cache_write)?,
            },
        ))
    }
}

pub fn save(dir: &Path, call: &Call) -> Result<Value> {
    let (key, rates) = serde_json::from_value::<Edit>(call.input.clone())?.parse()?;
    let _lock = storage::lock(dir, call)?;
    let mut catalog = load(dir)?;
    let change = json!({"key":key,"before":catalog.get(&key),"after":rates,
        "message":"本机使用此计价插件的所有应用将共用该费率，已入账费用保持不变。"});
    if storage::confirmed(call, &change)? {
        catalog.insert(key, rates);
        persist(dir, &catalog)?;
    }
    Ok(change)
}

pub(super) fn persist(dir: &Path, rates: &Catalog) -> Result<()> {
    storage::store_checked(dir, "rates.json", rates, |file| {
        let stored: Catalog = serde_json::from_slice(&fs::read(file)?)?;
        ensure!(&stored == rates, "rate table changed during save");
        Ok(())
    })
}

pub fn unoverride(dir: &Path, call: &Call) -> Result<Value> {
    let model = call.input["model"]
        .as_str()
        .context("missing model")?
        .trim();
    text(model)?;
    let key = key(model, call.input["tier"].as_str().map(str::trim)).context("invalid tier")?;
    let _lock = storage::lock(dir, call)?;
    let mut overrides = load(dir)?;
    let rate = overrides.remove(&key).context("no such override")?;
    let change = json!({"key":key,"before":rate,"after":null,
        "message":"取消此手工覆盖。后续使用目录或规则计价，缺少费率时保留未知。已有金额保持不变。"});
    if storage::confirmed(call, &change)? {
        persist(dir, &overrides)?;
    }
    Ok(change)
}

/// Import only what the active plugin exports via pricing.list. Re-read on
/// confirmation so a concurrent edit on either side invalidates the preview.
pub fn import(
    dir: &Path,
    call: &Call,
    source: Catalog,
    from: Option<&str>,
    to: &str,
) -> Result<Value> {
    validate(&source)?;
    let _lock = storage::lock(dir, call)?;
    let mut target = load(dir)?;
    let mut changes = vec![];
    for (key, rate) in &source {
        if target.get(key) != Some(rate) {
            changes.push(json!({"key":key,"before":target.get(key),"after":rate}));
        }
    }
    let same = from == Some(to);
    let message = if same {
        "当前绑定已经指向本插件，无需重复迁入。要从其他表迁入，请先将计价组绑定到来源插件。"
    } else {
        "仅将当前计价插件的手工费率合并为本插件的覆盖项。原表和绑定保持不变，请核对差异后再切换。"
    };
    let change = json!({
        "source_plugin":from,"target_plugin":to,"same_implementation":same,
        "source_version":storage::digest(&serde_json::to_vec(&source)?),
        "target_version":storage::digest(&serde_json::to_vec(&target)?),
        "unchanged":source.len()-changes.len(), "changes":changes,
        "message":message
    });
    if storage::confirmed(call, &change)? && !changes.is_empty() {
        target.extend(source);
        persist(dir, &target)?;
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_plugin_sdk::Phase;

    fn request() -> Call {
        serde_json::from_value(json!({
            "capability":"pricing.save", "node":"local", "app":"", "instance":"default",
            "phase":"preview",
            "input":{"model":"demo","tier":"priority","input":"1.2300","output":"4","cache_read":"0","cache_write":""}
        })).unwrap()
    }

    #[test]
    fn edits_are_atomic_and_reject_stale_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("pricing");
        let mut call = request();
        let preview = save(&dir, &call).unwrap();
        assert!(!dir.exists());
        assert_eq!(preview["before"], Value::Null);
        assert_eq!(preview["key"], "demo@priority");
        assert!(preview["message"].as_str().unwrap().contains("共用该费率"));
        assert_eq!(
            preview["after"],
            json!({"input":"1.23","output":"4","cache_read":"0"})
        );
        call.phase = Phase::Apply;
        call.preview = Some(preview.clone());
        assert_eq!(save(&dir, &call).unwrap(), preview);
        assert!(save(&dir, &call).is_err());
        assert_eq!(load(&dir).unwrap()["demo@priority"].input, "1.23");
        let mut other = request();
        other.input["tier"] = json!("standard");
        other.preview = Some(save(&dir, &other).unwrap());
        other.phase = Phase::Apply;
        save(&dir, &other).unwrap();
        assert_eq!(load(&dir).unwrap().len(), 2);
        assert_eq!(load(&dir).unwrap()["demo"].output, "4");
    }

    #[test]
    fn prevent_invalid_price_and_partial_catalog_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let mut call = request();
        for invalid in ["-1", "0.0000000000001", "NaN", ""] {
            call.input["input"] = json!(invalid);
            assert!(save(tmp.path(), &call).is_err());
        }
        call.input = json!({"model":"demo","tier":"@priority","input":"1","output":"2"});
        assert!(save(tmp.path(), &call).is_err());
        let file = tmp.path().join("rates.json");
        fs::write(&file, "invalid").unwrap();
        assert!(save(tmp.path(), &request()).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "invalid");
    }
}
