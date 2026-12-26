//! Pricing never rewrites the measured event. Every accepted amount records
//! the selected units before both multipliers, and the four final USD amounts.
use crate::{
    Policy,
    catalog::{self, Catalog},
    directory::Directory,
    litellm::{Model, Selection, Units, product},
    settings::Settings,
    storage,
};
use agentdrome_metrics::{ComponentRates, Components, CostKind, Quote, Usage, money};
use anyhow::{Result, ensure};
use rust_decimal::Decimal;
use std::path::Path;

pub struct Book {
    policy: Policy,
    settings: Settings,
    overrides: Catalog,
    directory: Option<Directory>,
    pub version: String,
}

struct Tariff {
    selection: Selection,
    source: String,
    class: String,
    factor: Decimal,
    basis: Option<&'static str>,
}

impl Tariff {
    fn new(selection: Selection, source: String, class: &str) -> Self {
        Self {
            selection,
            source,
            class: class.into(),
            factor: Decimal::ONE,
            basis: None,
        }
    }

    fn covers(&self, counts: [u64; 4]) -> bool {
        counts
            .into_iter()
            .zip(self.selection.rates)
            .all(|(n, unit)| n == 0 || unit.is_some())
    }
}

fn observed_tier(row: &Usage) -> (Option<&str>, Option<&str>) {
    let metadata = row.metadata.as_ref();
    if let Some(tier) = metadata.and_then(|m| m.response_tier.as_deref()) {
        return (Some(tier), Some("response"));
    }
    if row.tier_source.as_deref() != Some("response")
        && let Some(tier) = metadata.and_then(|m| m.request_tier.as_deref())
    {
        return (Some(tier), Some("request"));
    }
    (row.tier.as_deref(), row.tier_source.as_deref())
}

fn charge(
    units: Units,
    counts: [u64; 4],
    tier: Decimal,
    provider: Decimal,
) -> Option<(Components, String)> {
    let mut amounts = [Decimal::ZERO; 4];
    let mut sum = Decimal::ZERO;
    let million = Decimal::from(1_000_000);
    for (i, count) in counts.into_iter().enumerate() {
        if count == 0 {
            continue;
        }
        let n = product(units[i]?, Decimal::from(count))?;
        let price = product(product(n, tier)?, provider)?;
        let usd = price.checked_div(million)?.normalize();
        if usd.scale() > 18 || product(usd, million)? != price {
            return None;
        }
        let next = sum.checked_add(usd)?;
        if next.checked_sub(usd)? != sum || next.checked_sub(sum)? != usd {
            return None;
        }
        sum = next;
        amounts[i] = usd;
    }
    let [input, output, cache_read, cache_write] = amounts.map(|n| n.to_string());
    Some((
        Components {
            input,
            output,
            cache_read,
            cache_write,
        },
        sum.normalize().to_string(),
    ))
}

impl Book {
    pub fn load(dir: &Path, policy: Policy, rates: Option<Catalog>) -> Result<Self> {
        Self::load_source(dir, policy, rates, crate::directory::Source::Active)
    }

    pub fn load_source(
        dir: &Path,
        policy: Policy,
        rates: Option<Catalog>,
        source: crate::directory::Source,
    ) -> Result<Self> {
        // The v1 inline rate table describes the entire quote, independent
        // from the host's configured prices and matching rules.
        if let Some(table) = rates {
            ensure!(
                source == crate::directory::Source::Active,
                "指定手工费率时不能同时指定其他目录版本"
            );
            return Self::new(Policy::Manual, table, Settings::default(), None);
        }
        let overrides = catalog::load(dir)?;
        let (settings, directory) = if policy == Policy::Manual {
            (Settings::default(), None)
        } else {
            (Settings::load(dir, policy)?, Some(source.open(dir)?))
        };
        Self::new(policy, overrides, settings, directory)
    }

    fn new(
        policy: Policy,
        overrides: Catalog,
        settings: Settings,
        directory: Option<Directory>,
    ) -> Result<Self> {
        catalog::validate(&overrides)?;
        let digest = storage::digest(&serde_json::to_vec(&(&overrides, &settings))?);
        let snapshot = directory.as_ref().map_or("manual", Directory::version);
        let version = format!("{}:2:{snapshot}:{digest}", settings.effective(policy).id());
        Ok(Self {
            policy,
            overrides,
            settings,
            directory,
            version,
        })
    }

    fn model(&self, name: &str) -> Option<&Model> {
        self.directory.as_ref()?.models().get(name)
    }

    fn manual(&self, name: &str, tier: Option<&str>) -> Option<Tariff> {
        let row = self.overrides.get(&catalog::key(name, tier)?)?;
        // Catalog validation runs once before the batch is priced.
        let rates = [
            Some(&row.input),
            Some(&row.output),
            row.cache_read.as_ref(),
            row.cache_write.as_ref(),
        ]
        .map(|rate| rate.and_then(|s| money(s).ok()));
        let source = if self.policy == Policy::Manual {
            "manual"
        } else {
            "override"
        };
        Some(Tariff::new(
            Selection { rates, above: 0 },
            source.into(),
            if tier.is_some() {
                "tier_override"
            } else {
                "standard"
            },
        ))
    }

    fn select(&self, name: &str, tier: Option<&str>, context: u64) -> Option<Tariff> {
        let model = self.model(name);
        let standard = || {
            self.manual(name, None).or_else(|| {
                let model = model?;
                Some(Tariff::new(
                    model.select("standard", context)?,
                    format!("litellm:{}", model.provider),
                    "standard",
                ))
            })
        };
        let Some(tier) = tier else { return standard() };
        if let Some(rate) = self.manual(name, Some(tier)) {
            return Some(rate);
        }
        let explicit = |class: &str| {
            let model = model?;
            Some(Tariff::new(
                model.select(class, context)?,
                format!("litellm:{}", model.provider),
                class,
            ))
        };
        if let Some(rate) = explicit(tier) {
            return Some(rate);
        }
        if tier == "fast"
            && model.is_some_and(|m| m.provider != "anthropic")
            && let Some(rate) = self
                .manual(name, Some("priority"))
                .or_else(|| explicit("priority"))
        {
            return Some(rate);
        }
        // A factor is an alternative to explicit tier prices. Never combine
        // the two, even when a component is missing from the explicit tier.
        let configured = self
            .settings
            .tier_multipliers
            .get(&catalog::key(name, Some(tier))?);
        let (factor, basis) = if let Some(multiplier) = configured {
            (money(multiplier).ok()?, "configured_tier")
        } else if tier == "fast" && model?.provider == "anthropic" {
            (model?.fast?, "litellm_fast")
        } else {
            return None;
        };
        let mut rate = standard()?;
        rate.factor = factor;
        rate.basis = Some(basis);
        Some(rate)
    }

    pub fn quote(&self, row: &mut Usage) -> Result<()> {
        row.validate()?;
        if row.cost_kind != CostKind::Unknown || row.end.is_some() {
            return Ok(());
        }
        let meta = row.metadata.as_ref();
        let raw = row
            .pricing_model
            .as_deref()
            .or_else(|| meta.and_then(|m| m.response_model.as_deref()))
            .unwrap_or(&row.model);
        let (tier, source) = observed_tier(row);
        let class = tier.filter(|name| !matches!(*name, "default" | "standard" | "auto"));
        let exact = self.model(raw).is_some()
            || self.manual(raw, class).is_some()
            || self.manual(raw, None).is_some();
        let (name, matching) = self.settings.resolve(raw, exact);
        let provider = meta
            .and_then(|m| m.provider_ref.as_deref())
            .unwrap_or(&row.provider);
        let factor = self.settings.provider_multipliers.get(provider);
        let provider_factor = factor
            .map(|s| money(s))
            .transpose()?
            .unwrap_or(Decimal::ONE);
        let mut quote = Quote {
            model: name.into(),
            catalog: self.policy.id().into(),
            version: self.version.clone(),
            tier: tier.map(str::to_owned),
            tier_source: source.map(str::to_owned),
            tier_multiplier: "1".into(),
            provider_multiplier: provider_factor.to_string(),
            multiplier_source: factor.map(|_| "configured_provider".into()),
            rule: Some(matching.into()),
            rates: None,
            components: None,
            reason: None,
        };
        match self.calculate(row, &mut quote, class, matching, provider_factor) {
            Ok(total) => {
                row.cost_usd = Some(total);
                row.cost_kind = CostKind::Estimate;
            }
            Err(reason) => quote.reason = Some(reason.into()),
        }
        row.quote = Some(quote);
        row.validate()
    }
    fn calculate(
        &self,
        row: &Usage,
        quote: &mut Quote,
        class: Option<&str>,
        matching: &str,
        provider_factor: Decimal,
    ) -> std::result::Result<String, &'static str> {
        let name = &quote.model;
        if !row.tokens_known() {
            return Err("tokens_unknown");
        }
        let context = row
            .input
            .checked_add(row.cache_read)
            .and_then(|n| n.checked_add(row.cache_write))
            .ok_or("context_overflow")?;
        let counts = [row.input, row.output, row.cache_read, row.cache_write];
        let mut selected = self.select(name, class, context);
        let fallback = self.policy == Policy::Fallback
            && class.is_some()
            && selected.as_ref().is_none_or(|t| !t.covers(counts));
        if fallback {
            selected = self.select(name, None, context);
        }
        let Some(tariff) = selected else {
            return Err(
                if class.is_some() && self.select(name, None, context).is_some() {
                    "tier_unpriced"
                } else {
                    "model_unpriced"
                },
            );
        };
        let suffix = if fallback { "/base_fallback" } else { "" };
        quote.rule = Some(format!(
            "{matching}/{}/above-{}{suffix}",
            tariff.class, tariff.selection.above
        ));
        quote.catalog = tariff.source.clone();
        quote.tier_multiplier = tariff.factor.to_string();
        if let Some(basis) = tariff.basis {
            quote.multiplier_source = Some(if quote.multiplier_source.is_some() {
                format!("{basis}+configured_provider")
            } else {
                basis.into()
            });
        }
        let [input, output, cache_read, cache_write] = tariff
            .selection
            .rates
            .map(|unit| unit.map(|n| n.to_string()));
        quote.rates = Some(ComponentRates {
            input,
            output,
            cache_read,
            cache_write,
        });
        if !tariff.covers(counts) {
            return Err("component_unpriced");
        }
        let (parts, total) = charge(
            tariff.selection.rates,
            counts,
            tariff.factor,
            provider_factor,
        )
        .ok_or("amount_unrepresentable")?;
        quote.components = Some(parts);
        Ok(total)
    }
}

#[cfg(test)]
mod tests;
