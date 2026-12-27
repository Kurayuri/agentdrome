//! Authorization is supplied separately from ranking data. The caller builds
//! both from its own snapshot, never from an untrusted inference request.
use agentdrome_metrics::observed;
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const LIMIT: usize = 32;

#[derive(Deserialize, Clone, Copy, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Responses,
    Chat,
    Anthropic,
    Gemini,
}

#[derive(Deserialize, Clone, Copy, Default, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Healthy,
    #[default]
    Unknown,
    Unhealthy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: Uuid,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: Uuid,
    pub revision: u64,
    pub protocol: Protocol,
    pub model: String,
    #[serde(default)]
    pub health: Health,
    #[serde(default = "unit_weight")]
    pub weight: u16,
    pub quota_percent: Option<f64>,
    #[serde(default)]
    pub failures: u32,
    pub last_failure_at: Option<i64>,
}

fn unit_weight() -> u16 {
    1
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum State {
    Unsubmitted,
    Rejected,
    Submitted,
    Unknown,
    Failed,
    Cancelled,
    Success,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub id: Uuid,
    revision: u64,
    state: State,
    // Neither of these may default to false. An omitted signal is not
    // evidence that the upstream received no data or that billing is safe.
    stream_started: bool,
    possibly_billed: bool,
}

impl Attempt {
    pub fn stop(&self) -> Option<&'static str> {
        if self.stream_started {
            return Some("stream_started");
        }
        if self.possibly_billed {
            return Some("possibly_billed");
        }
        match self.state {
            State::Unsubmitted | State::Rejected => None,
            State::Cancelled => Some("cancelled"),
            State::Success => Some("completed"),
            State::Submitted | State::Unknown | State::Failed => Some("outcome_unknown"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    version: u8,
    pub protocol: Protocol,
    pub model: String,
    pub fixed: Uuid,
    authorized: Vec<Grant>,
    pub candidates: Vec<Candidate>,
    pub now: i64,
    pub session_hash: Option<String>,
    pub preferred: Option<Grant>,
    pub request_id: Option<Uuid>,
    #[serde(default)]
    pub allow_retry: bool,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
}

pub fn parse(app: &str, value: &Value) -> Result<Input> {
    // Do not propagate serde's free-form field values into error messages.
    ensure!(
        value.is_object() && value.get("preferred").is_none_or(Value::is_object),
        "invalid routing request"
    );
    let input =
        Input::deserialize(value).map_err(|_| anyhow::anyhow!("invalid routing request"))?;
    ensure!(
        input.version == 1
            && input.now >= 0
            && matches!(
                (app, input.protocol),
                (
                    "codex",
                    Protocol::Responses | Protocol::Chat | Protocol::Anthropic
                ) | ("agy", Protocol::Gemini)
            )
            && observed::model(&input.model).is_some(),
        "unsupported routing scope"
    );
    ensure!(
        (1..=LIMIT).contains(&input.authorized.len())
            && (1..=LIMIT).contains(&input.candidates.len())
            && input.attempts.len() <= input.candidates.len(),
        "invalid routing set size"
    );
    ensure!(
        input.session_hash.as_ref().is_none_or(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        }) && input.request_id.is_none_or(|id| !id.is_nil()),
        "expected an opaque routing key"
    );
    let mut grants = BTreeMap::new();
    for grant in &input.authorized {
        ensure!(
            !grant.id.is_nil()
                && grant.revision > 0
                && grants.insert(grant.id, grant.revision).is_none(),
            "invalid or repeated route grant"
        );
    }
    let mut candidates = BTreeMap::new();
    for c in &input.candidates {
        ensure!(
            grants.get(&c.id) == Some(&c.revision) && candidates.insert(c.id, c).is_none(),
            "unauthorized, stale or repeated candidate"
        );
        ensure!(
            observed::model(&c.model).is_some()
                && (1..=1000).contains(&c.weight)
                && c.quota_percent
                    .is_none_or(|n| n.is_finite() && (0.0..=100.0).contains(&n))
                && c.last_failure_at
                    .is_none_or(|t| (0..=input.now).contains(&t)),
            "invalid routing evidence"
        );
    }
    ensure!(candidates.contains_key(&input.fixed), "unknown fixed route");
    if let Some(prior) = &input.preferred {
        ensure!(
            input.session_hash.is_some()
                && candidates.get(&prior.id).is_some_and(|c| {
                    c.revision == prior.revision
                        && c.model == input.model
                        && c.protocol == input.protocol
                }),
            "invalid session preference"
        );
    }
    let mut tried = BTreeSet::new();
    for a in &input.attempts {
        ensure!(
            candidates.get(&a.id).is_some_and(|c| {
                c.revision == a.revision && c.model == input.model && c.protocol == input.protocol
            }) && tried.insert(a.id),
            "unknown, mismatched or repeated attempt"
        );
    }
    Ok(input)
}
