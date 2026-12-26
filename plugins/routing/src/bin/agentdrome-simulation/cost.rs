//! The simulation supplies final USD rates per million disjoint tokens. It
//! never reads the user's price catalog or manufactures recorded charges.
use super::input::{Candidate, Request};
use agentdrome_metrics::{ComponentRates, Components, CostKind, Total, Usage, money};
use anyhow::{Result, ensure};
use serde_json::json;

fn prices(rates: &ComponentRates) -> [Option<&str>; 4] {
    [
        rates.input.as_deref(),
        rates.output.as_deref(),
        rates.cache_read.as_deref(),
        rates.cache_write.as_deref(),
    ]
}

pub fn validate(rates: &ComponentRates) -> Result<()> {
    // Bounds keep a 1-token charge and even the largest 4-component quote
    // exactly representable with the ledger's 18 fractional USD digits.
    for raw in prices(rates).into_iter().flatten() {
        let (whole, decimals) = raw.split_once('.').unwrap_or((raw, "0"));
        ensure!(
            (1..=7).contains(&whole.len())
                && (1..=12).contains(&decimals.len())
                && whole
                    .bytes()
                    .chain(decimals.bytes())
                    .all(|c| c.is_ascii_digit())
                && money(raw).is_ok(),
            "expected a nonnegative USD rate with up to 7 integer and 12 fractional digits"
        );
    }
    Ok(())
}

pub fn add(
    total: &mut Total,
    app: &str,
    index: usize,
    request: &Request,
    selected: &Candidate,
) -> Result<Option<String>> {
    let mut row: Usage = serde_json::from_value(json!({
        "id": format!("simulation-{index}"), "app": app, "at": request.at,
        "provider": format!("candidate-{}", selected.id), "model": selected.model,
        "source": "simulation", "input": request.input, "output": request.output,
        "cache_read": request.cache_read, "cache_write": request.cache_write,
    }))?;
    let rates = selected.rates.as_ref().map(prices).unwrap_or_default();
    let units = rates.map(|price| price.and_then(|s| money(s).ok()));
    if let Some((_, amount)) = Components::charge(&row, units, 1_u32.into(), 1_u32.into()) {
        row.cost_kind = CostKind::Estimate;
        row.cost_usd = Some(amount);
    }
    row.validate()?;
    total.add(&row)?;
    Ok(row.cost_usd)
}
