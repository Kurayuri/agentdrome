//! Wire types shared by collectors, pricing and telemetry. No I/O or database policy.
mod charge;
mod query;
mod total;
mod v2;
pub use charge::exact_product;
pub use query::query_schema;
pub use total::Total;
pub mod observed;
pub use v2::*;

use anyhow::{Result, ensure};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostKind {
    #[default]
    Unknown,
    Estimate,
    Recorded,
}

fn one() -> u64 {
    1
}

/// Unix seconds. Input is always fresh input. Cached units are disjoint from it.
/// An absent amount means unpriced, independently of whether tokens are zero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub id: String,
    pub app: String,
    pub at: i64,
    pub model: String,
    pub provider: String,
    pub input: u64,
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<String>,
    #[serde(default)]
    pub cost_kind: CostKind,
    #[serde(default = "one")]
    pub requests: u64,
    /// Exclusive end of a historical daily aggregate. Detail rows omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<String>,
    // Version the independent extensions, not the process protocol. Absent
    // extensions leave the exact v1 wire representation and digests intact.
    #[serde(
        rename = "metadata_v2",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub metadata: Option<UsageMetadata>,
    #[serde(rename = "quote_v2", default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
}

pub fn text(value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control),
        "invalid metric field"
    );
    Ok(())
}

pub fn money(amount: &str) -> Result<Decimal> {
    let value = Decimal::from_str_exact(amount)?.normalize();
    ensure!(
        value >= Decimal::ZERO && value.scale() <= 18,
        "amount must be nonnegative with at most 18 decimals"
    );
    Ok(value)
}

impl Usage {
    pub fn validate(&self) -> Result<()> {
        for s in [
            &self.id,
            &self.app,
            &self.model,
            &self.provider,
            &self.source,
        ] {
            text(s)?;
        }
        for s in [
            &self.tier,
            &self.tier_source,
            &self.effort,
            &self.request_model,
            &self.pricing_model,
        ]
        .into_iter()
        .flatten()
        {
            text(s)?;
        }
        ensure!(
            self.at >= 0 && self.requests > 0,
            "invalid usage date or count"
        );
        ensure!(
            self.success_count.is_none_or(|n| n <= self.requests),
            "invalid success count"
        );
        if let Some(ms) = &self.avg_latency_ms {
            money(ms)?;
        }
        if let Some(end) = self.end {
            ensure!(
                end > self.at && end - self.at <= 26 * 3600,
                "invalid day interval"
            );
        } else {
            ensure!(
                self.requests == 1,
                "detail record must represent one request"
            );
        }
        ensure!(
            self.cost_usd.is_none() == (self.cost_kind == CostKind::Unknown),
            "cost_kind and amount disagree"
        );
        if let Some(amount) = &self.cost_usd {
            money(amount)?;
        }
        if let Some(meta) = &self.metadata {
            meta.validate(self)?;
        }
        if let Some(quote) = &self.quote {
            quote.validate(self)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub id: String,
    pub app: String,
    pub at: i64,
    pub provider: String,
    pub status: String,
    pub metrics: Vec<Metric>,
    #[serde(rename = "target_v2", default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub key: String,
    pub label: String,
    pub percent: Option<f64>,
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    pub total: Option<f64>,
    pub unit: Option<String>,
    pub reset_at: Option<i64>,
}

impl Observation {
    /// Keep the relative order of v2 samples captured within one Unix second
    /// even after a delayed or out-of-order delivery. V1 IDs stay opaque.
    pub fn new_id() -> String {
        Self::stamp().0
    }

    fn stamp() -> (String, i64) {
        let instant = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let id = format!("quota:{:020}:{}", instant.as_nanos(), uuid::Uuid::new_v4());
        (id, instant.as_secs() as i64)
    }

    /// Take the sample time and ordered ID from a single clock reading. An
    /// invalid measurement is a failed read of the same target, never zero.
    pub fn for_target(
        app: &str,
        target: TargetRef,
        kind: &str,
        status: &str,
        metrics: Vec<Metric>,
    ) -> Result<Self> {
        let (id, at) = Self::stamp();
        let mut sample = Self {
            id,
            at,
            app: app.to_owned(),
            provider: target
                .provider_ref
                .clone()
                .unwrap_or_else(|| kind.to_owned()),
            target: Some(target),
            status: status.to_owned(),
            metrics,
        };
        if sample.validate().is_err() {
            sample.status = "invalid_response".into();
            sample.metrics.clear();
            sample.validate()?;
        }
        Ok(sample)
    }

    pub fn validate(&self) -> Result<()> {
        for s in [&self.id, &self.app, &self.provider, &self.status] {
            text(s)?;
        }
        ensure!(
            self.at >= 0 && self.metrics.len() <= 128,
            "invalid observation"
        );
        if let Some(target) = &self.target {
            target.validate()?;
            ensure!(
                (self.status == "ok") != self.metrics.is_empty(),
                "inconsistent target observation"
            );
            for metric in &self.metrics {
                ensure!(
                    metric.percent.is_none_or(|p| (0.0..=100.0).contains(&p))
                        && metric.reset_at.is_none_or(|v| v > 0)
                        && [metric.percent, metric.remaining, metric.used, metric.total]
                            .iter()
                            .any(Option::is_some),
                    "invalid target metric"
                );
            }
        }
        let mut keys = std::collections::HashSet::new();
        for metric in &self.metrics {
            text(&metric.key)?;
            text(&metric.label)?;
            if let Some(unit) = &metric.unit {
                text(unit)?;
            }
            ensure!(keys.insert(&metric.key), "duplicate metric key");
            for value in [metric.percent, metric.used, metric.remaining, metric.total]
                .into_iter()
                .flatten()
            {
                ensure!(value.is_finite(), "invalid metric value");
            }
        }
        Ok(())
    }
}
