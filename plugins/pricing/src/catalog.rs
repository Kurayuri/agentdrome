//! All catalog mutation is local and goes through a single-key preview.
use agentdrome_metrics::{money, text};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Deserialize, Serialize)]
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
    let _lock = if call.phase == Phase::Apply {
        fs::create_dir_all(dir)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("rates.lock"))?;
        file.lock()?;
        Some(file)
    } else {
        ensure!(call.phase == Phase::Preview, "expected preview or apply");
        None
    };
    let mut catalog = load(dir)?;
    let change = json!({"key":key,"before":catalog.get(&key),"after":rates,
        "message":"本机使用此计价插件的所有应用将共用该费率，已入账费用保持不变。"});
    if call.phase == Phase::Apply {
        ensure!(
            call.preview.as_ref() == Some(&change),
            "rates changed, preview again"
        );
        catalog.insert(key, rates);
        let mut out = NamedTempFile::new_in(dir)?;
        out.write_all(&serde_json::to_vec_pretty(&catalog)?)?;
        out.as_file().sync_all()?;
        out.persist(dir.join("rates.json"))?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;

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
