//! Evaluate one explicitly selected report, never a batch average. Unknown
//! report fields may contain model outputs, prompts, diagnostics or paths.
//! Only validated identifiers, numeric evidence and fixed codes leave here.
mod evidence;

use agentdrome_metrics::observed;
use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const SINGLE: &str = "fpd-detection-v1";
const BATCH: &str = "fpd-detection-batch-v1";
const MAX_REPORTS: usize = 128;
const MAX_ROUNDS: usize = 128;
const MAX_EXPECTED: usize = 32;

fn threshold() -> f64 {
    0.8
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    requested_model: &'a str,
    // Read the selected evidence directly from the caller's Value. A report
    // can contain large, private samples that must never be copied to output.
    #[serde(rename = "report")]
    _report: serde::de::IgnoredAny,
    #[serde(borrow)]
    expected_models: Option<Vec<&'a str>>,
    #[serde(default = "threshold")]
    min_confidence: f64,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Match,
    ModelMismatch,
    NotModel,
    UnsupportedSchema,
    InvalidReport,
    RequestMismatch,
    AmbiguousReport,
    Cancelled,
    InconsistentCounts,
    NoSamples,
    Unscorable,
    InvalidPrediction,
    Uncalibrated,
    LowConfidence,
    MixedEvidence,
    NoMajority,
}

type Evaluation<T> = Result<T, Reason>;

#[derive(Default, Serialize)]
struct Evidence {
    total_rounds: usize,
    scored_rounds: usize,
    not_model_rounds: usize,
    winner_votes: usize,
    predicted_model: Option<String>,
    probability: Option<f64>,
}

fn model(id: &str) -> Option<String> {
    // Share the telemetry allowlist. In particular, no whitespace, URLs,
    // traversal, free-form names or credential-like identifiers are returned.
    if id.len() > 160 {
        return None;
    }
    let normalized = id.to_ascii_lowercase();
    if normalized.split('/').any(|part| {
        part.starts_with("sk-")
            || !part
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
    }) {
        return None;
    }
    observed::model(&normalized)
}

fn selected<'a>(payload: &'a Value, requested: &str) -> Evaluation<&'a Value> {
    if payload.get("cancelled").is_some_and(|v| v != false) {
        return Err(Reason::Cancelled);
    }
    let report = match payload["schema"].as_str() {
        Some(SINGLE) => payload,
        Some(BATCH) => {
            let entries = payload["results"]
                .as_array()
                .filter(|r| (1..=MAX_REPORTS).contains(&r.len()))
                .ok_or(Reason::InvalidReport)?;
            let mut chosen = None;
            for entry in entries {
                let id = entry["request"]["model"]
                    .as_str()
                    .ok_or(Reason::InvalidReport)?;
                if id == requested && chosen.replace(entry).is_some() {
                    return Err(Reason::AmbiguousReport);
                }
            }
            chosen.ok_or(Reason::RequestMismatch)?
        }
        _ => return Err(Reason::UnsupportedSchema),
    };
    if report["schema"] != SINGLE {
        return Err(Reason::UnsupportedSchema);
    }
    if report["request"]["model"] != requested {
        return Err(Reason::RequestMismatch);
    }
    if report.get("cancelled").is_some_and(|v| v != false) {
        return Err(Reason::Cancelled);
    }
    if !payload["error"].is_null() || !report["error"].is_null() {
        return Err(Reason::InvalidReport);
    }
    Ok(report)
}

fn evaluate(
    payload: &Value,
    request: &Request<'_>,
    expected: &BTreeSet<String>,
    summary: &mut Evidence,
) -> Evaluation<Reason> {
    let report = selected(payload, request.requested_model)?;
    // Some single-run reports carry their analysis and samples directly.
    let rounds = match report.get("rounds") {
        None if report["analysis"].is_object() => std::slice::from_ref(report),
        Some(Value::Array(items)) if (1..=MAX_ROUNDS).contains(&items.len()) => items,
        _ => return Err(Reason::InvalidReport),
    };
    summary.total_rounds = rounds.len();
    if [
        report.get("requested_rounds"),
        report.get("completed_rounds"),
        report["request"].get("repeat"),
    ]
    .into_iter()
    .flatten()
    .any(|count| *count != rounds.len())
    {
        return Err(Reason::InconsistentCounts);
    }
    if rounds.len() == 1
        && !report["analysis"].is_null()
        && report["analysis"] != rounds[0]["analysis"]
    {
        return Err(Reason::InvalidReport);
    }

    let mut votes: BTreeMap<String, Vec<evidence::Vote>> = BTreeMap::new();
    for (index, round) in rounds.iter().enumerate() {
        if round.get("index").is_some_and(|v| *v != index + 1) {
            return Err(Reason::InconsistentCounts);
        }
        match evidence::vote(round, report["request"].get("count"), expected)? {
            None => summary.not_model_rounds += 1,
            Some(vote) => {
                summary.scored_rounds += 1;
                votes.entry(vote.prediction.clone()).or_default().push(vote);
            }
        }
    }
    if report
        .get("scored_rounds")
        .is_some_and(|count| *count != summary.scored_rounds)
    {
        return Err(Reason::InconsistentCounts);
    }
    if summary.not_model_rounds == rounds.len() {
        return Ok(Reason::NotModel);
    }
    if summary.not_model_rounds != 0 {
        return Err(Reason::MixedEvidence);
    }
    let (winner, matching) = votes
        .into_iter()
        .find(|(_, group)| group.len() * 2 > rounds.len())
        .ok_or(Reason::NoMajority)?;
    if matching.iter().any(|v| v.matches != matching[0].matches) {
        return Err(Reason::MixedEvidence);
    }
    summary.winner_votes = matching.len();
    // Repeated identical values at the threshold must not drift below it.
    let average = matching.iter().enumerate().fold(0.0, |mean, (i, vote)| {
        mean + (vote.probability - mean) / (i + 1) as f64
    });
    summary.probability = Some(average);
    // A tie cannot be resolved by picking the first candidate. Low-confidence
    // rounds cannot supply the deciding vote, even for an apparent match.
    let confident = matching
        .iter()
        .filter(|v| v.probability >= request.min_confidence)
        .count();
    if average < request.min_confidence || confident * 2 <= rounds.len() {
        return Err(Reason::LowConfidence);
    }
    summary.predicted_model = Some(winner);
    Ok(if matching[0].matches {
        Reason::Match
    } else {
        Reason::ModelMismatch
    })
}

pub fn inspect(value: &Value) -> Result<Value> {
    ensure!(
        value["expected_models"]
            .as_array()
            .is_none_or(|ids| ids.len() <= MAX_EXPECTED),
        "预期模型数量无效"
    );
    let request = Request::deserialize(value).map_err(|_| anyhow!("模型指纹检查参数无效"))?;
    let report = &value["report"];
    ensure!(
        report.is_object()
            && model(request.requested_model).is_some()
            && (0.0..=1.0).contains(&request.min_confidence)
            && value.get("expected_models").is_none_or(Value::is_array),
        "模型指纹检查参数无效"
    );
    let ids = request
        .expected_models
        .as_deref()
        .filter(|ids| !ids.is_empty())
        .unwrap_or_else(|| std::slice::from_ref(&request.requested_model));
    let expected: BTreeSet<String> = ids.iter().filter_map(|id| model(id)).collect();
    ensure!(ids.len() == expected.len(), "预期模型标识无效或重复");

    let mut summary = Evidence::default();
    let reason =
        evaluate(report, &request, &expected, &mut summary).unwrap_or_else(|reason| reason);
    let status = match reason {
        Reason::Match => "match",
        Reason::NotModel | Reason::ModelMismatch => "mismatch",
        _ => "inconclusive",
    };
    let mut result = json!(summary);
    result["reason"] = json!(reason);
    result["status"] = json!(status);
    result["requested_model"] = json!(request.requested_model);
    result["network"] = json!(false);
    Ok(result)
}

pub fn input_schema() -> Value {
    let id = json!({"type":"string","minLength":1,"maxLength":160,"pattern":"^[a-zA-Z0-9_./:-]+$"});
    json!({"type":"object","additionalProperties":false,"required":["requested_model","report"],
        "properties":{"requested_model":id,"report":{"type":"object","title":"已脱敏的 lmfpd 报告"},
            "expected_models":{"type":"array","maxItems":MAX_EXPECTED,"uniqueItems":true,"items":id,
                "title":"预期模型，省略时使用请求模型"},
            "min_confidence":{"type":"number","minimum":0,"maximum":1,"default":threshold(),"title":"最低校准置信度"}}})
}

pub fn output_schema() -> Value {
    use Reason::*;
    let count = json!({"type":"integer","minimum":0,"maximum":MAX_ROUNDS});
    json!({"type":"object","additionalProperties":false,
        "required":["status","reason","network","requested_model","predicted_model","probability",
            "winner_votes","scored_rounds","total_rounds","not_model_rounds"],
        "properties":{
            "status":{"enum":["match","mismatch","inconclusive"]},"network":{"const":false},
            "reason":{"enum":[Match,ModelMismatch,NotModel,UnsupportedSchema,InvalidReport,
                RequestMismatch,AmbiguousReport,Cancelled,InconsistentCounts,NoSamples,Unscorable,
                InvalidPrediction,Uncalibrated,LowConfidence,MixedEvidence,NoMajority]},
            "requested_model":{"type":"string","minLength":1,"maxLength":160},
            "predicted_model":{"type":["string","null"],"minLength":1,"maxLength":160},
            "probability":{"type":["number","null"],"minimum":0,"maximum":1},
            "winner_votes":count,"scored_rounds":count,"total_rounds":count,"not_model_rounds":count}})
}

#[cfg(test)]
mod tests;
