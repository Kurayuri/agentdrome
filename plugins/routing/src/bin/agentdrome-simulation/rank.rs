//! G04 receives only synthetic references in a fixed order. The simulator
//! has no binding or authority to dispatch a plan.
use super::{
    input::{Batch, Candidate, Pool, Request},
    quota::{Projection, State},
};
use agentdrome_routing::{Policy, rank};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Fixed,
    Ordered,
    Adaptive,
}

#[derive(Deserialize)]
struct Route {
    id: Uuid,
    reason: String,
}

#[derive(Deserialize)]
struct Plan {
    candidates: Vec<Route>,
    excluded: Vec<Route>,
}

fn reference(id: u8) -> Uuid {
    Uuid::from_u128(u128::from(id))
}

fn plan(app: &str, batch: &Batch, req: &Request, model: &str, policy: Policy) -> Result<Plan> {
    let authorized: Vec<_> = batch
        .candidates
        .iter()
        .map(|c| json!({"id":reference(c.id), "revision":1}))
        .collect();
    let candidates: Vec<_> = batch
        .candidates
        .iter()
        .map(|c| {
            json!({
                "id":reference(c.id), "revision":1, "model":c.model, "protocol":c.protocol,
                "health":c.health, "failures":c.failures, "last_failure_at":c.last_failure_at
            })
        })
        .collect();
    let snapshot = json!({
        "version":1, "now":req.at, "protocol":req.protocol, "model":model,
        "authorized":authorized, "candidates":candidates, "fixed":reference(batch.fixed),
    });
    Ok(serde_json::from_value(rank(app, &snapshot, policy)?)?)
}

#[derive(Serialize)]
pub struct Evidence {
    id: u8,
    reason: String,
    #[serde(flatten)]
    pub projection: Projection,
}

pub struct Choice {
    pub selected: Option<usize>,
    pub reason: String,
    pub candidates: Vec<Evidence>,
}

// Lexicographic priority. Unknown pressure is neutral, never an empty
// balance. Exact ties prefer measured evidence, then the requested model.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Priority {
    unknown_health: bool,
    other_intent: bool,
    pressure_bps: i64,
    unknown_quota: bool,
    model: usize,
    index: usize,
}

impl Priority {
    fn new(index: usize, route: &Candidate, model: usize, req: &Request, view: Projection) -> Self {
        Self {
            unknown_health: route.health == "unknown",
            other_intent: !route.intents.contains(&req.intent),
            pressure_bps: view.pressure_bps.unwrap_or(0),
            unknown_quota: view.pressure_bps.is_none(),
            model,
            index,
        }
    }

    fn decisive_factor(&self, other: &Self) -> &'static str {
        if self.unknown_health != other.unknown_health {
            "known_health"
        } else if self.other_intent != other.other_intent {
            "intent_match"
        } else if self.pressure_bps != other.pressure_bps {
            "quota_pace"
        } else if self.unknown_quota != other.unknown_quota {
            "known_quota"
        } else if self.model != other.model {
            "model_preference"
        } else {
            "candidate_order"
        }
    }
}

pub fn choose(
    app: &str,
    batch: &Batch,
    pools: &[Pool],
    req: &Request,
    strategy: Strategy,
) -> Result<Choice> {
    let policy = if strategy == Strategy::Fixed {
        Policy::Fixed
    } else {
        Policy::Ordered
    };
    let mut plans = vec![plan(app, batch, req, &req.model, policy)?];
    if strategy == Strategy::Adaptive {
        // Check each expressly permitted model as its own exact-match G04
        // request. A model change can never waive protocol or breaker checks.
        for model in &req.alternatives {
            plans.push(plan(app, batch, req, model, policy)?);
        }
    }
    let mut choice = Choice {
        selected: None,
        reason: "no_eligible_route".into(),
        candidates: vec![],
    };
    let mut ranked = Vec::new();
    for (index, route) in batch.candidates.iter().enumerate() {
        let model = req
            .models()
            .take(plans.len())
            .position(|m| *m == route.model)
            .unwrap_or(0);
        let plan = &plans[model];
        let projection = Projection::inspect(pools, route, req);
        let has_id = |r: &Route| r.id == reference(route.id);
        let reason = if let Some(excluded) = plan.excluded.iter().find(|r| has_id(r)) {
            excluded.reason.clone()
        } else {
            let position = plan
                .candidates
                .iter()
                .position(has_id)
                .context("missing routing decision")?;
            if strategy == Strategy::Adaptive {
                if projection.quota == State::Insufficient {
                    "quota_insufficient".into()
                } else {
                    ranked.push(Priority::new(index, route, model, req, projection));
                    String::new()
                }
            } else if position == 0 {
                choice.selected = Some(index);
                choice.reason = plan.candidates[position].reason.clone();
                choice.reason.clone()
            } else {
                "ordered_backup".into()
            }
        };
        choice.candidates.push(Evidence {
            id: route.id,
            reason,
            projection,
        });
    }
    ranked.sort_unstable();
    if let Some((first, others)) = ranked.split_first() {
        choice.selected = Some(first.index);
        let reason = others
            .first()
            .map_or("only_eligible", |second| first.decisive_factor(second));
        choice.reason = reason.into();
        choice.candidates[first.index].reason = reason.into();
        for other in others {
            choice.candidates[other.index].reason =
                format!("lost_on_{}", first.decisive_factor(other));
        }
    }
    Ok(choice)
}
