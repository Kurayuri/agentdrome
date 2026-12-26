//! Pure routing over a single immutable snapshot. No active probes, clocks,
//! credentials, request bodies, retries, or cross-request caches live here.
use crate::input::{Attempt, Candidate, Health, Input};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const BREAKER_FAILURES: u32 = 3;
const COOL_DOWN_SECONDS: i64 = 60;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Fixed,
    Ordered,
    Weighted,
}

impl Policy {
    pub fn plugin(self) -> &'static str {
        match self {
            Self::Fixed => "routing-fixed",
            Self::Ordered => "routing-ordered",
            Self::Weighted => "routing-weighted",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Fixed => "固定供应商",
            Self::Ordered => "健康顺序与熔断",
            Self::Weighted => "权重、额度与会话粘性",
        }
    }
}

#[derive(Serialize)]
struct Route {
    id: Uuid,
    revision: u64,
    reason: &'static str,
}

impl Candidate {
    fn route(&self, reason: &'static str) -> Route {
        Route {
            id: self.id,
            revision: self.revision,
            reason,
        }
    }

    fn exclusion(&self, input: &Input, policy: Policy) -> Option<&'static str> {
        if self.protocol != input.protocol {
            return Some("protocol_mismatch");
        }
        if self.model != input.model {
            return Some("model_mismatch");
        }
        if input.attempts.iter().any(|a| a.id == self.id) {
            return Some("already_attempted");
        }
        if policy == Policy::Fixed {
            return (self.id != input.fixed).then_some("not_fixed");
        }
        if self.health == Health::Unhealthy {
            return Some("unhealthy");
        }
        if self.failures >= BREAKER_FAILURES
            && self
                .last_failure_at
                .is_none_or(|at| input.now - at < COOL_DOWN_SECONDS)
        {
            return Some("circuit_open");
        }
        if policy == Policy::Weighted && self.quota_percent == Some(0.0) {
            return Some("quota_exhausted");
        }
        None
    }

    fn reason(&self, input: &Input, policy: Policy) -> &'static str {
        match policy {
            Policy::Fixed => "fixed",
            // Only the sender can coordinate a single half-open probe.
            _ if self.failures >= BREAKER_FAILURES => "half_open",
            Policy::Ordered if self.health == Health::Unknown => "unknown_health",
            Policy::Ordered => "healthy_order",
            Policy::Weighted if input.session_hash.is_some() => "session_weight",
            Policy::Weighted if input.request_id.is_some() => "request_weight",
            Policy::Weighted => "effective_weight",
        }
    }

    fn score(&self, input: &Input) -> f64 {
        // A new session and an ordinary request use the same effective
        // weights. A prior success is considered separately, after filtering.
        let mut hash = Sha256::new();
        hash.update(b"agentdrome-routing-v1\0");
        let mut weight = f64::from(self.weight);
        if let Some(remaining) = self.quota_percent {
            weight *= remaining.max(1e-9) / 100.0;
        }
        if let Some(session) = &input.session_hash {
            hash.update(session.as_bytes());
        } else {
            let Some(request) = input.request_id else {
                // Offline comparisons without a sampling key rank by weight.
                return -weight;
            };
            hash.update(request.as_bytes());
        }
        hash.update(self.id.as_bytes());
        hash.update(self.revision.to_be_bytes());
        let bytes: [u8; 8] = hash.finalize()[..8].try_into().unwrap();
        let bits = u64::from_be_bytes(bytes) >> 12;
        let uniform = (bits + 1) as f64 / ((1_u64 << 52) + 1) as f64;
        -uniform.ln() / weight
    }
}

#[derive(Serialize)]
pub struct Plan {
    version: u8,
    policy: Policy,
    decision: &'static str,
    reason: &'static str,
    candidates: Vec<Route>,
    excluded: Vec<Route>,
}

fn stop(input: &Input, policy: Policy) -> Option<&'static str> {
    if input.attempts.is_empty() {
        return None;
    }
    if let Some(reason) = input.attempts.iter().find_map(Attempt::stop) {
        return Some(reason);
    }
    if !input.allow_retry {
        return Some("retry_not_allowed");
    }
    (policy == Policy::Fixed).then_some("fixed_no_retry")
}

pub fn select(input: &Input, policy: Policy) -> Plan {
    let mut plan = Plan {
        version: 1,
        policy,
        decision: "stop",
        reason: "no_eligible_route",
        candidates: Vec::new(),
        excluded: Vec::new(),
    };
    if let Some(reason) = stop(input, policy) {
        plan.reason = reason;
        return plan;
    }
    let mut eligible = Vec::new();
    for candidate in &input.candidates {
        if let Some(reason) = candidate.exclusion(input, policy) {
            plan.excluded.push(candidate.route(reason));
        } else {
            let score = if policy == Policy::Weighted {
                candidate.score(input)
            } else {
                0.0
            };
            eligible.push((candidate, score));
        }
    }
    if policy == Policy::Weighted {
        // A previous success on one lease cannot starve routes which have
        // not yet received traffic. Never use a preference during a retry.
        let preferred = |c: &Candidate| {
            input.attempts.is_empty()
                && c.health == Health::Healthy
                && c.failures == 0
                && input.preferred.as_ref().is_some_and(|p| p.id == c.id)
        };
        eligible.sort_by(|(a, x), (b, y)| {
            preferred(b)
                .cmp(&preferred(a))
                .then_with(|| x.total_cmp(y))
                .then_with(|| a.id.cmp(&b.id))
        });
    } else if policy == Policy::Ordered {
        eligible.sort_by_key(|(c, _)| c.health == Health::Unknown);
    }
    plan.candidates = eligible
        .into_iter()
        .map(|(c, _)| c.route(c.reason(input, policy)))
        .collect();
    if let Some(first) = plan.candidates.first() {
        plan.decision = if input.attempts.is_empty() {
            "send"
        } else {
            "retry"
        };
        plan.reason = first.reason;
    }
    plan
}
