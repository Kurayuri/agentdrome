//! Normalize LiteLLM text prices to the same per-million convention as local
//! overrides. Ignore unrelated capabilities, media and cache-duration prices.
use agentdrome_metrics::{exact_product as product, text};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const FIELDS: [&str; 4] = [
    "input_cost_per_token",
    "output_cost_per_token",
    "cache_read_input_token_cost",
    "cache_creation_input_token_cost",
];

pub type Units = [Option<Decimal>; 4];
pub type Models = BTreeMap<String, Model>;
type Schedule = BTreeMap<u64, Units>;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub provider: String,
    pub fast: Option<Decimal>,
    prices: BTreeMap<String, Schedule>,
}

#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub rates: Units,
    pub above: u64,
    // Relative to context zero. A rate can change and later return to the
    // original value, so comparing only the two endpoints is insufficient.
    pub variable: [bool; 4],
}

fn tier_long_price(plain: Decimal, short: Decimal, long: Decimal) -> Option<Decimal> {
    if plain.is_zero() {
        return None;
    }
    if plain == short {
        return Some(long);
    }
    let amount = product(long, short)?;
    let derived = amount.checked_div(plain)?.normalize();
    (derived.scale() <= 18 && product(derived, plain)? == amount).then_some(derived)
}

fn decimal(value: &Value) -> Result<Decimal> {
    let raw = match value {
        Value::Number(number) => number.to_string(),
        Value::String(s) => s.clone(),
        _ => anyhow::bail!("invalid LiteLLM rate"),
    };
    let value = if let Some((base, _)) = raw.split_once(['e', 'E']) {
        Decimal::from_str_exact(base)?;
        Decimal::from_scientific(&raw)?
    } else {
        Decimal::from_str_exact(&raw)?
    };
    ensure!(value >= Decimal::ZERO, "negative LiteLLM rate");
    Ok(value.normalize())
}

fn rate_field(name: &str) -> Option<(usize, &str, u64)> {
    let (index, suffix) = FIELDS
        .iter()
        .enumerate()
        .find_map(|(i, prefix)| name.strip_prefix(prefix).map(|suffix| (i, suffix)))?;
    let (over, suffix) = if let Some(rest) = suffix.strip_prefix("_above_") {
        let (number, suffix) = rest.split_once("k_tokens")?;
        let over = number.parse::<u64>().ok()?.checked_mul(1000)?;
        if over == 0 {
            return None;
        }
        (over, suffix)
    } else {
        (0, suffix)
    };
    let tier = match suffix {
        "" => "standard",
        "_priority" | "_fast" | "_ultrafast" | "_flex" | "_scale" => &suffix[1..],
        _ => return None,
    };
    Some((index, tier, over))
}

pub fn parse(document: Value) -> Result<Models> {
    let rows = document
        .as_object()
        .context("expected LiteLLM model dictionary")?;
    let mut models = Models::new();
    for (name, value) in rows {
        if name == "sample_spec"
            || value
                .get("mode")
                .is_some_and(|m| !matches!(m.as_str(), Some("chat" | "completion" | "responses")))
        {
            continue;
        }
        let fields = value.as_object().context("invalid LiteLLM model")?;
        if !fields.contains_key(FIELDS[0]) && !fields.contains_key(FIELDS[1]) {
            continue;
        }
        text(name)?;
        let provider = value["litellm_provider"]
            .as_str()
            .context("missing LiteLLM provider")?;
        text(provider)?;
        ensure!(provider.len() <= 128, "invalid LiteLLM provider");
        let fast = value
            .pointer("/provider_specific_entry/fast")
            .map(decimal)
            .transpose()?;
        ensure!(fast.is_none_or(|v| v.scale() <= 18), "invalid Fast factor");
        let mut prices = BTreeMap::<String, Schedule>::new();
        for (field, number) in fields {
            let Some((i, tier, above)) = rate_field(field) else {
                continue;
            };
            let unit = product(decimal(number)?, Decimal::from(1_000_000))
                .context("LiteLLM rate overflow")?;
            ensure!(unit.scale() <= 18, "invalid LiteLLM rate precision");
            let rates = prices
                .entry(tier.into())
                .or_default()
                .entry(above)
                .or_default();
            ensure!(rates[i].replace(unit).is_none(), "ambiguous LiteLLM rate");
        }
        let base = prices
            .get("standard")
            .and_then(|s| s.get(&0))
            .context("missing base rates")?;
        ensure!(
            base[0].is_some() && base[1].is_some(),
            "incomplete base rates"
        );
        models.insert(
            name.to_owned(),
            Model {
                provider: provider.into(),
                fast,
                prices,
            },
        );
    }
    ensure!(!models.is_empty(), "no supported LiteLLM text prices");
    Ok(models)
}

impl Model {
    pub(super) fn validate(&self) -> Result<()> {
        text(&self.provider)?;
        ensure!(
            self.provider.len() <= 128
                && self
                    .fast
                    .is_none_or(|v| v >= Decimal::ZERO && v.scale() <= 18),
            "invalid catalog provider or fast rate"
        );
        let base = self
            .prices
            .get("standard")
            .and_then(|s| s.get(&0))
            .context("missing standard rates")?;
        ensure!(
            base[0].is_some() && base[1].is_some(),
            "incomplete standard rates"
        );
        for (tier, schedule) in &self.prices {
            ensure!(
                matches!(
                    tier.as_str(),
                    "standard" | "priority" | "fast" | "ultrafast" | "flex" | "scale"
                ) && !schedule.is_empty(),
                "unsupported price schedule"
            );
            for (threshold, rates) in schedule {
                ensure!(
                    threshold % 1000 == 0
                        && rates.iter().any(Option::is_some)
                        && rates
                            .iter()
                            .flatten()
                            .all(|r| *r >= Decimal::ZERO && r.scale() <= 18),
                    "invalid price threshold or unit rate"
                );
            }
        }
        Ok(())
    }

    pub fn select(&self, tier: &str, context: u64) -> Option<Selection> {
        let schedule = self.prices.get(tier)?;
        let short = schedule.get(&0).copied().unwrap_or_default();
        let mut chosen = [None; 4];
        let mut threshold = [0; 4];
        let mut variable = [false; 4];
        let mut highest = 0;
        // Each component can have its own thresholds. A tier-specific long
        // price always takes precedence over the derived long-context rate.
        for (&over, rates) in schedule.range(..context.max(1)) {
            for (i, rate) in rates.iter().enumerate() {
                if rate.is_some() {
                    variable[i] |= short[i] != *rate;
                    chosen[i] = *rate;
                    threshold[i] = over;
                    highest = over;
                }
            }
        }
        if chosen.iter().all(Option::is_none) {
            return None;
        }
        if tier != "standard" {
            let base = self.prices.get("standard")?;
            let plain = base.get(&0)?;
            for (&over, rates) in base.range(1..context.max(1)) {
                let explicit = schedule.get(&over);
                for (i, long) in rates.iter().enumerate() {
                    let Some(long) = long else { continue };
                    if explicit.is_some_and(|units| units[i].is_some()) {
                        continue;
                    }
                    // Earlier effective bands still matter to a turn total,
                    // even when a later explicit rate applies at its endpoint.
                    let price = plain[i]
                        .zip(short[i])
                        .and_then(|(p, s)| tier_long_price(p, s, *long));
                    variable[i] |= short[i] != price;
                    if over > threshold[i] {
                        highest = highest.max(over);
                        chosen[i] = price;
                    }
                }
            }
        }
        Some(Selection {
            rates: chosen,
            above: highest,
            variable,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mixed_thresholds_and_tier_specific_prices_are_per_component() {
        let models = parse(json!({"test":{
            "litellm_provider":"openai", "input_cost_per_token":"2e-6", "output_cost_per_token":0.000004,
            "input_cost_per_token_priority":"3e-6", "output_cost_per_token_priority":"12e-6",
            "input_cost_per_token_above_200k_tokens":"4e-6",
            "input_cost_per_token_above_272k_tokens":"5e-6",
            "output_cost_per_token_above_200k_tokens":"8e-6",
            "output_cost_per_token_above_200k_tokens_priority":"20e-6"
        }})).unwrap();
        let model = &models["test"];
        let pair = |ctx| model.select("priority", ctx).unwrap().rates[..2].to_vec();
        assert_eq!(pair(200_000), [Some(3.into()), Some(12.into())]);
        assert_eq!(pair(272_000), [Some(6.into()), Some(20.into())]);
        assert_eq!(pair(272_001), [Some(Decimal::new(75, 1)), Some(20.into())]);
        assert!(model.select("flex", 0).is_none());
    }

    #[test]
    fn explicit_tier_prices_shadow_only_the_same_component_and_boundary() {
        let models = parse(json!({"test":{
            "litellm_provider":"local","input_cost_per_token":"1e-6","output_cost_per_token":"2e-6",
            "input_cost_per_token_priority":"3e-6","output_cost_per_token_priority":"4e-6",
            "input_cost_per_token_above_1k_tokens":"5e-6",
            "output_cost_per_token_above_1k_tokens":"6e-6",
            "input_cost_per_token_above_1k_tokens_priority":"3e-6",
            "output_cost_per_token_above_2k_tokens_priority":"4e-6"
        }}))
        .unwrap();
        let model = &models["test"];
        let low = model.select("priority", 1000).unwrap();
        let mid = model.select("priority", 2000).unwrap();
        let high = model.select("priority", 2001).unwrap();
        assert_eq!(low.variable, [false; 4]);
        assert_eq!(mid.rates[..2], [Some(3.into()), Some(12.into())]);
        assert_eq!(low.rates, high.rates);
        assert_eq!(high.variable, [false, true, false, false]);
    }

    #[test]
    fn unsupported_catalogs_and_partial_corruption_are_rejected() {
        for value in [
            json!({}),
            json!({"nontext":{"mode":"embedding"}}),
            json!({"a":{"litellm_provider":"p","input_cost_per_token":1}}),
            json!({"a":{"litellm_provider":"p","input_cost_per_token":1,"output_cost_per_token":0,
                "cache_read_input_token_cost":-1}}),
            json!({"a":{"litellm_provider":"p","input_cost_per_token":"1e-40","output_cost_per_token":"1"}}),
        ] {
            assert!(parse(value).is_err());
        }
    }
}
