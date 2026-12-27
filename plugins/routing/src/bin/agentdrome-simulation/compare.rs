use super::{
    cost,
    input::Batch,
    quota::{self, State},
    rank::{self, Strategy},
};
use agentdrome_metrics::Total;
use anyhow::Result;
use serde_json::{Value, json};

pub fn run(app: &str, batch: &Batch) -> Result<Value> {
    let policies = [Strategy::Fixed, Strategy::Ordered, Strategy::Adaptive]
        .into_iter()
        .map(|strategy| simulate(app, batch, strategy))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"version":1, "network":false, "policies":policies}))
}

fn simulate(app: &str, batch: &Batch, strategy: Strategy) -> Result<Value> {
    let mut pools = batch.pools.clone();
    let mut total = Total::default();
    let mut previous = None;
    let mut switches = 0;
    let mut stopped = 0;
    let mut unknown = 0;
    let mut over_quota = 0;
    let mut decisions = Vec::with_capacity(batch.requests.len());

    for (index, req) in batch.requests.iter().enumerate() {
        let choice = rank::choose(app, batch, &pools, req, strategy)?;
        let (provider_id, model, amount) = if let Some(i) = choice.selected {
            let selected = &batch.candidates[i];
            let projection = choice.candidates[i].projection;
            match projection.quota {
                State::Unknown | State::Expired => unknown += 1,
                State::Insufficient => over_quota += 1,
                State::Within | State::Ahead => {}
            }
            if previous.is_some_and(|id| id != selected.id) {
                switches += 1;
            }
            previous = Some(selected.id);
            quota::debit(&mut pools, selected, req);
            let price = cost::add(&mut total, app, index, req, selected)?;
            (Some(selected.id), Some(&selected.model), price)
        } else {
            // A stop carries no cost and does not reset the previous route.
            stopped += 1;
            (None, None, None)
        };
        decisions.push(json!({
            "index":index, "provider_id":provider_id, "model":model,
            "reason":choice.reason, "estimated_usd":amount, "candidates":choice.candidates,
        }));
    }
    let sums = total.value();
    Ok(json!({
        "policy":strategy, "selected":sums["requests"], "stopped":stopped, "switches":switches,
        "estimated_usd":sums["estimated_usd"], "unknown_requests":sums["unknown_requests"],
        "unknown_quota_requests":unknown, "over_quota_requests":over_quota, "decisions":decisions,
    }))
}
