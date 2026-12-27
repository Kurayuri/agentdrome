//! Decimal strings remain decimal strings. Missing cache components are
//! unknown and must never be synthesized as free tokens.
use super::*;
use agentdrome_metrics::{Usage, money, text};
use serde::Serialize;
use std::collections::BTreeMap;

pub(super) fn label(value: &str) -> bool {
    value.trim() == value && text(value).is_ok()
}
pub(super) fn amount(value: &str) -> bool {
    value.len() <= 48
        && value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && money(value).is_ok_and(|d| d.scale() <= 12)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    input: String,
    output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_read: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write: Option<String>,
}

impl Rate {
    fn check(&self) -> Outcome<()> {
        if !amount(&self.input)
            || !amount(&self.output)
            || self.cache_read.as_deref().is_some_and(|v| !amount(v))
            || self.cache_write.as_deref().is_some_and(|v| !amount(v))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn rate_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= 769 && !key.chars().any(char::is_control)
}

pub(super) fn rates(data: &Value) -> Outcome<Value> {
    let values: BTreeMap<String, Rate> = decode(data["rates"].clone())?;
    for (key, rate) in &values {
        if !rate_key(key) {
            return Err(invalid());
        }
        rate.check()?;
    }
    Ok(json!({"rates":values}))
}

pub(super) fn saved(data: &Value) -> Outcome<Value> {
    let key = data["key"]
        .as_str()
        .filter(|key| rate_key(key))
        .ok_or_else(invalid)?;
    let before: Option<Rate> = decode(data["before"].clone())?;
    let after: Option<Rate> = decode(data["after"].clone())?;
    for value in [&before, &after].into_iter().flatten() {
        value.check()?;
    }
    Ok(json!({"key":key,"before":before,"after":after,
        "impact":"本机所有应用共用的费率表。只影响后续计价，历史金额保持不变。"}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Key {
    pub model: String,
    pub tier: Option<String>,
}
impl Key {
    pub fn args(self) -> Outcome<Value> {
        if !label(&self.model)
            || self
                .tier
                .as_ref()
                .is_some_and(|s| !label(s) || s.contains('@'))
        {
            return Err(invalid());
        }
        let mut row = json!({"model":self.model});
        if let Some(tier) = self.tier {
            row["tier"] = json!(tier);
        }
        Ok(row)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    key: Key,
    rate: Rate,
}

pub(super) fn save(input: Value) -> Outcome<Value> {
    let edit: Edit = decode(input)?;
    edit.rate.check()?;
    let mut result = edit.key.args()?;
    result
        .as_object_mut()
        .ok_or_else(invalid)?
        .extend(json!(edit.rate).as_object().ok_or_else(invalid)?.clone());
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    application: Option<String>,
    model: String,
    provider: String,
    tier: Option<String>,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    source: Option<String>,
}

pub(super) fn quote(input: Value, compare: bool) -> Outcome<Value> {
    let item: Sample = decode(input)?;
    let application = item.application.as_deref().unwrap_or("codex");
    if !agentdrome_contracts::valid_id(application)
        || !label(&item.model)
        || !label(&item.provider)
        || item
            .tier
            .as_ref()
            .is_some_and(|s| !label(s) || s.contains('@'))
        || [item.input, item.output, item.cache_read, item.cache_write]
            .into_iter()
            .any(|n| n > 1_000_000_000_000)
    {
        return Err(invalid());
    }
    let row = json!({"id":"preview","at":1,"app":application,"model":item.model,"provider":item.provider,
        "source":"sample","tier":item.tier,"input":item.input,"output":item.output,
        "cache_read":item.cache_read,"cache_write":item.cache_write});
    let mut request = json!({"records":[row]});
    match (compare, item.source.as_deref()) {
        (false, None) => {}
        (true, Some(source)) if directory::known(source) => request["source"] = json!(source),
        _ => return Err(invalid()),
    }
    Ok(request)
}

pub(super) fn priced(request: &Value, data: &Value) -> Outcome<Value> {
    let mut expected: Usage = decode(request["records"][0].clone())?;
    let mut actual: Vec<Usage> = decode(data["records"].clone())?;
    if actual.len() != 1 {
        return Err(invalid());
    }
    expected
        .accept_quote(actual.remove(0))
        .map_err(|_| invalid())?;
    Ok(
        json!({"cost_usd":expected.cost_usd,"cost_kind":expected.cost_kind,
        "quote":expected.quote,"model":expected.model,"selected":request["source"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_overrides_are_distinct_from_zero_and_prices_cannot_change_usage() {
        let valid = json!({"key":{"model":"m"},"rate":{"input":"0","output":"1.000000000001"}});
        let args = save(valid.clone()).unwrap();
        assert!(args.get("cache_read").is_none());
        for value in ["-1", "1e-20", "0.0000000000001", "0.1/2"] {
            let mut bad = valid.clone();
            bad["rate"]["input"] = json!(value);
            assert!(save(bad).is_err());
        }
        let model =
            json!({"model":"m","provider":"p","input":3,"output":2,"cache_read":0,"cache_write":0});
        let req = quote(model, false).unwrap();
        assert!(priced(&req, &req).unwrap()["cost_usd"].is_null());
        let mut altered = req.clone();
        altered["records"][0]["input"] = json!(0);
        assert!(priced(&req, &altered).is_err());
    }
}
