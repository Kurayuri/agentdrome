//! Additive typed extensions. An unversioned record is frozen v1. A v2
//! producer only emits the extensions it can substantiate.
use crate::{CostKind, Usage, money, text};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    #[default]
    Unknown,
    Selected,
    Verified,
}

fn known() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_revision: Option<String>,
    #[serde(default)]
    pub evidence: Evidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default = "known")]
    pub tokens_known: bool,
}

impl Default for UsageMetadata {
    fn default() -> Self {
        Self {
            source_ref: None,
            instance: None,
            account_ref: None,
            provider_ref: None,
            config_revision: None,
            provider_revision: None,
            evidence: Evidence::Unknown,
            request_id: None,
            request_tier: None,
            response_tier: None,
            response_model: None,
            outcome: None,
            tokens_known: true,
        }
    }
}

impl UsageMetadata {
    pub(crate) fn validate(&self, row: &Usage) -> Result<()> {
        for field in [
            &self.source_ref,
            &self.instance,
            &self.account_ref,
            &self.provider_ref,
            &self.config_revision,
            &self.provider_revision,
            &self.request_id,
            &self.request_tier,
            &self.response_tier,
            &self.response_model,
            &self.outcome,
        ]
        .into_iter()
        .flatten()
        {
            text(field)?;
        }
        ensure!(
            self.evidence != Evidence::Unknown
                || (self.account_ref.is_none() && self.provider_ref.is_none()),
            "unsubstantiated account or provider"
        );
        ensure!(
            self.tokens_known
                || (row.input == 0
                    && row.output == 0
                    && row.cache_read == 0
                    && row.cache_write == 0
                    && row.cost_kind == CostKind::Unknown),
            "unmeasured request cannot include token counts or a charge"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetRef {
    pub id: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

impl TargetRef {
    /// Stable wire fingerprint shared by explicit selection and periodic
    /// observation. Keep the original catalog field order and nulls.
    pub fn revision_for(
        &self,
        node: &str,
        app: &str,
        instance: &str,
        provider_revision: Option<u64>,
        account_revision: Option<u64>,
        capability: &str,
    ) -> String {
        let fields = serde_json::json!([
            node,
            app,
            instance,
            self.id,
            self.account_ref,
            self.pool_ref,
            self.plan,
            provider_revision,
            account_revision,
            capability
        ]);
        format!("{:x}", Sha256::digest(fields.to_string().as_bytes()))
    }

    /// Only a stable pool, observed by the default native client, qualifies
    /// for automatic association with the current-login target.
    pub fn current_native(node: &str, app: &str, pool: &str, plan: Option<&str>) -> Self {
        let mut target = Self {
            id: "native:current".into(),
            revision: String::new(),
            account_ref: None,
            provider_ref: None,
            pool_ref: Some(pool.into()),
            plan: plan.map(str::to_owned),
        };
        target.revision = target.revision_for(node, app, "default", None, None, "quota.native");
        target
    }

    pub fn validate(&self) -> Result<()> {
        text(&self.id)?;
        text(&self.revision)?;
        for field in [
            &self.account_ref,
            &self.provider_ref,
            &self.pool_ref,
            &self.plan,
        ]
        .into_iter()
        .flatten()
        {
            text(field)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Components {
    pub input: String,
    pub output: String,
    pub cache_read: String,
    pub cache_write: String,
}

impl Components {
    fn amounts(&self) -> [&str; 4] {
        [
            &self.input,
            &self.output,
            &self.cache_read,
            &self.cache_write,
        ]
    }
    pub(crate) fn sum(&self) -> Result<Decimal> {
        self.amounts()
            .into_iter()
            .try_fold(Decimal::ZERO, |total, amount| {
                let unit = money(amount)?;
                let next = total.checked_add(unit).context("cost overflow")?;
                ensure!(
                    next.checked_sub(unit) == Some(total) && next.checked_sub(total) == Some(unit),
                    "imprecise cost"
                );
                Ok(next)
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentRates {
    pub input: Option<String>,
    pub output: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub model: String,
    pub catalog: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_source: Option<String>,
    pub tier_multiplier: String,
    pub provider_multiplier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiplier_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rates: Option<ComponentRates>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<Components>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Quote {
    pub(crate) fn validate(&self, row: &Usage) -> Result<()> {
        for field in [&self.model, &self.catalog, &self.version] {
            text(field)?;
        }
        for field in [
            &self.tier,
            &self.tier_source,
            &self.multiplier_source,
            &self.rule,
            &self.reason,
        ]
        .into_iter()
        .flatten()
        {
            text(field)?;
        }
        let tier = money(&self.tier_multiplier)?;
        let provider = money(&self.provider_multiplier)?;
        if let Some(rates) = &self.rates {
            let units = [
                rates.input.as_deref().map(money).transpose()?,
                rates.output.as_deref().map(money).transpose()?,
                rates.cache_read.as_deref().map(money).transpose()?,
                rates.cache_write.as_deref().map(money).transpose()?,
            ];
            // Older quotes may include only the decomposition. When a rate
            // table is supplied, each charge must also match its own counter.
            if let Some(parts) = &self.components {
                let expected = crate::charge::component_amounts(row, units, tier, provider)
                    .context("missing rate or unrepresentable charge")?;
                for (value, calculated) in parts.amounts().into_iter().zip(expected) {
                    ensure!(
                        money(value)? == calculated,
                        "component differs from quoted rate"
                    );
                }
            }
        }
        match (row.cost_usd.as_deref(), &self.components, &self.reason) {
            (Some(total), Some(parts), None) => ensure!(
                parts.sum()? == money(total)?,
                "quote total differs from components"
            ),
            (None, None, Some(_)) => {}
            _ => anyhow::bail!("price needs components or an unknown reason"),
        }
        Ok(())
    }
}

impl Usage {
    pub fn tokens_known(&self) -> bool {
        self.metadata.as_ref().is_none_or(|m| m.tokens_known)
    }

    /// Pin the observations supplied by the caller, including raw tier evidence.
    /// Only an unpriced detail can receive a quote. A catalog is never proof of
    /// an actual charge, including when the calculated price is exactly zero.
    pub fn accept_quote(&mut self, quoted: Usage) -> Result<()> {
        quoted.validate()?;
        let mut expected = self.clone();
        if self.cost_kind == CostKind::Unknown && self.end.is_none() {
            ensure!(
                quoted.cost_kind != CostKind::Recorded,
                "a quote cannot certify a charge"
            );
            expected.cost_kind = quoted.cost_kind;
            expected.cost_usd.clone_from(&quoted.cost_usd);
            expected.quote.clone_from(&quoted.quote);
        }
        ensure!(
            expected == quoted,
            "pricing modified immutable usage fields"
        );
        *self = quoted;
        Ok(())
    }
}

/// Minimum data contract needed to preserve every record. This is independent
/// of a plugin's own version and the process protocol.
pub fn data_version(batch: &serde_json::Value) -> u8 {
    if ["records", "observations"].iter().any(|key| {
        batch[*key].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                ["metadata_v2", "quote_v2", "target_v2"]
                    .iter()
                    .any(|k| row.get(*k).is_some())
            })
        })
    }) {
        2
    } else {
        1
    }
}
