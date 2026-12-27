//! Exact summaries shared by ledger queries and standalone analytics.
use crate::{CostKind, Usage, money};
use anyhow::{Context, Result};
use serde_json::{Value, json};

// Fixed 10^-18 USD units. Integer accumulation cannot lose low digits when
// very large amounts and tiny request prices appear in the same window.
#[derive(Default)]
pub struct Total {
    requests: u64,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    recorded: i128,
    estimate: i128,
    unknown: u64,
    unknown_tokens: u64,
}

fn usd(units: i128) -> String {
    let digits = format!("{units:019}");
    let (left, right) = digits.split_at(digits.len() - 18);
    let fraction = right.trim_end_matches('0');
    if fraction.is_empty() {
        left.to_owned()
    } else {
        format!("{left}.{fraction}")
    }
}

impl Total {
    pub fn add(&mut self, u: &Usage) -> Result<()> {
        for (sum, n) in [
            (&mut self.requests, u.requests),
            (&mut self.input, u.input),
            (&mut self.output, u.output),
            (&mut self.read, u.cache_read),
            (&mut self.write, u.cache_write),
        ] {
            *sum = sum.checked_add(n).context("token count overflow")?;
        }
        if !u.tokens_known() {
            self.unknown_tokens += u.requests;
        }
        if let Some(raw) = &u.cost_usd {
            let amount = money(raw)?;
            let units = amount
                .mantissa()
                .checked_mul(10i128.pow(18 - amount.scale()))
                .context("cost overflow")?;
            let sum = if u.cost_kind == CostKind::Recorded {
                &mut self.recorded
            } else {
                &mut self.estimate
            };
            *sum = sum.checked_add(units).context("cost overflow")?;
            self.recorded
                .checked_add(self.estimate)
                .context("cost overflow")?;
        } else {
            self.unknown += u.requests;
        }
        Ok(())
    }

    /// The same exact amount used for sorting cost groups and serializing costs.
    pub fn cost_units(&self) -> i128 {
        self.recorded + self.estimate
    }

    /// Combine non-overlapping groups without converting currency to floats
    /// or rounding published totals back to the precision of a unit price.
    pub fn merge(&mut self, other: &Self) -> Result<()> {
        self.cost_units()
            .checked_add(other.cost_units())
            .context("cost overflow")?;
        for (sum, n) in [
            (&mut self.requests, other.requests),
            (&mut self.input, other.input),
            (&mut self.output, other.output),
            (&mut self.read, other.read),
            (&mut self.write, other.write),
            (&mut self.unknown, other.unknown),
            (&mut self.unknown_tokens, other.unknown_tokens),
        ] {
            *sum = sum.checked_add(n).context("token count overflow")?;
        }
        self.recorded += other.recorded;
        self.estimate += other.estimate;
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!({"requests":self.requests,"input":self.input,"output":self.output,
            "cache_read":self.read,"cache_write":self.write,"recorded_usd":usd(self.recorded),
            "estimated_usd":usd(self.estimate),"cost_usd":usd(self.cost_units()),
            "unknown_requests":self.unknown,"unknown_token_requests":self.unknown_tokens})
    }
}
