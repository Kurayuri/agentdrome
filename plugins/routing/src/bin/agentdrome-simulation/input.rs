use super::cost;
use agentdrome_metrics::{ComponentRates, observed};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

pub const LIMIT: u8 = 8;
pub const REQUESTS: usize = 128;
pub const MAX_COUNT: u64 = 1_000_000_000;
pub const MAX_POOL: u64 = 1_000_000_000_000;
pub const MAX_AT: i64 = 253_402_300_799;

// Keep these as string values on the wire. A derived unit enum would also
// deserialize {"code":null}, outside the advertised list of string labels.
pub const INTENTS: [&str; 4] = ["general", "code", "reasoning", "summary"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub at: i64,
    pub protocol: String,
    pub model: String,
    #[serde(default)]
    pub alternatives: Vec<String>,
    pub intent: String,
    pub input: u64,
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}

impl Request {
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    pub fn models(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.model).chain(&self.alternatives)
    }
}

fn unknown() -> String {
    "unknown".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: u8,
    pub protocol: String,
    pub model: String,
    pub intents: Vec<String>,
    #[serde(default = "unknown")]
    pub health: String,
    #[serde(default)]
    pub failures: u32,
    pub last_failure_at: Option<i64>,
    pub pool_id: Option<u8>,
    pub rates: Option<ComponentRates>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    pub id: u8,
    pub since: i64,
    pub spent: u64,
    pub remaining: u64,
    pub reset_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    version: u8,
    pub fixed: u8,
    #[serde(default)]
    pub pools: Vec<Pool>,
    pub candidates: Vec<Candidate>,
    pub requests: Vec<Request>,
}

fn references(ids: impl Iterator<Item = u8>) -> Result<BTreeSet<u8>> {
    let mut seen = BTreeSet::new();
    for id in ids {
        ensure!(
            (1..=LIMIT).contains(&id) && seen.insert(id),
            "invalid or repeated simulation ID"
        );
    }
    Ok(seen)
}

pub fn parse(input: &Value) -> Result<Batch> {
    // Refuse positional structs, raw payloads and arbitrary rate keys. Serde
    // errors may echo the offending value, so don't return them to the host.
    ensure!(input.is_object(), "expected an offline batch");
    for (name, limit) in [
        ("candidates", LIMIT as usize),
        ("pools", LIMIT as usize),
        ("requests", REQUESTS),
    ] {
        if let Some(rows) = input.get(name) {
            ensure!(
                rows.as_array().is_some_and(|v| v.len() <= limit
                    && v.iter().all(|row| {
                        row.is_object()
                            && row
                                .get("rates")
                                .is_none_or(|r| r.is_null() || r.is_object())
                    })),
                "invalid simulation list"
            );
        }
    }
    let batch =
        Batch::deserialize(input).map_err(|_| anyhow::anyhow!("invalid simulation input"))?;
    ensure!(
        batch.version == 1 && !batch.requests.is_empty(),
        "unsupported or empty simulation"
    );
    let ids = references(batch.candidates.iter().map(|c| c.id))?;
    let pools = references(batch.pools.iter().map(|p| p.id))?;
    ensure!(ids.contains(&batch.fixed), "unknown fixed candidate");
    let mut last = 0;
    for request in &batch.requests {
        ensure!(
            INTENTS.contains(&request.intent.as_str()),
            "invalid request intent"
        );
        ensure!(
            (last..=MAX_AT).contains(&request.at)
                && [
                    request.input,
                    request.output,
                    request.cache_read,
                    request.cache_write
                ]
                .into_iter()
                .all(|n| n <= MAX_COUNT)
                && request.alternatives.len() < LIMIT as usize
                && request.models().all(|m| observed::model(m).is_some())
                && request.models().collect::<BTreeSet<_>>().len()
                    == request.alternatives.len() + 1,
            "invalid model, token counts or request order"
        );
        last = request.at;
    }
    for pool in &batch.pools {
        ensure!(
            (0..=batch.requests[0].at).contains(&pool.since)
                && pool.reset_at > pool.since
                && pool.reset_at <= MAX_AT
                && pool.spent <= MAX_POOL
                && pool.remaining <= MAX_POOL,
            "invalid quota window"
        );
    }
    for c in &batch.candidates {
        ensure!(
            c.pool_id.is_none_or(|id| pools.contains(&id))
                && (1..=INTENTS.len()).contains(&c.intents.len())
                && c.intents.iter().all(|s| INTENTS.contains(&s.as_str()))
                && c.intents.iter().collect::<BTreeSet<_>>().len() == c.intents.len(),
            "invalid pool or repeated intent"
        );
        if let Some(rates) = &c.rates {
            cost::validate(rates)?;
        }
    }
    // Routing v1 additionally checks all models, protocols, health and failure times.
    Ok(batch)
}
