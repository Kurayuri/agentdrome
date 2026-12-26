//! The report may include untrusted sample text. Check completion metadata and
//! counts rather than storing or returning any of that text.
use super::{Evaluation, Reason, model};
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_SAMPLES: usize = 1024;
const MAX_CANDIDATES: usize = 1024;

pub(super) struct Vote {
    pub prediction: String,
    pub probability: f64,
    pub matches: bool,
}

fn populated(text: &Value) -> bool {
    text.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn completed(sample: &Value) -> bool {
    sample["state"] == "complete"
        && sample["error"].is_null()
        && sample.get("output").is_none_or(populated)
        && sample.get("text").is_none_or(populated)
}

fn samples(round: &Value, requested: Option<&Value>) -> Evaluation<()> {
    let used = round["analysis"]["used_outputs"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Reason::NoSamples)?;
    let mut count = None;
    // A report may retain only completion metadata or only the outputs.
    // Explicitly empty or failed samples are never evidence of a non-model.
    for (key, complete) in [
        ("samples", completed as fn(&Value) -> bool),
        ("outputs", populated),
    ] {
        if let Some(field) = round.get(key) {
            let items = field
                .as_array()
                .filter(|a| (1..=MAX_SAMPLES).contains(&a.len()))
                .ok_or(Reason::NoSamples)?;
            if !items.iter().all(complete) {
                return Err(Reason::NoSamples);
            }
            if count.is_some_and(|n| n != items.len()) {
                return Err(Reason::InconsistentCounts);
            }
            count = Some(items.len());
        }
    }
    let total = count.ok_or(Reason::NoSamples)?;
    if used > total as u64 || requested.is_some_and(|n| *n != total) {
        return Err(Reason::InconsistentCounts);
    }
    Ok(())
}

fn probability(value: &Value) -> Evaluation<f64> {
    value
        .as_f64()
        .filter(|p| (0.0..=1.0).contains(p))
        .ok_or(Reason::Uncalibrated)
}

// Slash aliases are useful for e.g. gpt-6-astra/6.1-sol. They must be
// anchored to the selected ID and corroborated by the first ranked entry.
// Never treat an arbitrary display name as a second model identity.
fn matches_expected(
    prediction: &str,
    analysis: &Value,
    first: &Value,
    expected: &BTreeSet<String>,
) -> Evaluation<bool> {
    let display = |value: Option<&Value>| match value {
        None => Ok(prediction.to_owned()),
        Some(name) => name
            .as_str()
            .and_then(model)
            .ok_or(Reason::InvalidPrediction),
    };
    let name = display(analysis.get("prediction_name"))?;
    if name != display(first.get("display_name"))? {
        return Err(Reason::InvalidPrediction);
    }
    if name == prediction {
        return Ok(expected.contains(prediction));
    }
    let aliases = name
        .strip_prefix(prediction)
        .and_then(|tail| tail.strip_prefix('/'))
        .ok_or(Reason::InvalidPrediction)?;
    let prefix_length = prediction
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .count();
    if prefix_length == 0 || !matches!(prediction.as_bytes().get(prefix_length), Some(b'-' | b'_'))
    {
        return Err(Reason::InvalidPrediction);
    }
    let prefix = &prediction[..=prefix_length];
    let mut matches = expected.contains(prediction) || expected.contains(&name);
    for alias in aliases.split('/') {
        if alias.starts_with(prefix) {
            matches |= expected.contains(alias);
        } else if alias.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            matches |= expected.contains(alias) || expected.contains(&format!("{prefix}{alias}"));
        } else {
            return Err(Reason::InvalidPrediction);
        }
    }
    Ok(matches)
}

/// None denotes a successful, explicitly classified non-model reply.
/// Missing evidence and contradictory fields always take the error path.
pub(super) fn vote(
    round: &Value,
    requested: Option<&Value>,
    expected: &BTreeSet<String>,
) -> Evaluation<Option<Vote>> {
    if round.get("cancelled").is_some_and(|v| v != false) {
        return Err(Reason::Cancelled);
    }
    let analysis = &round["analysis"];
    if !round["error"].is_null() || !analysis.is_object() || !analysis["error"].is_null() {
        return Err(Reason::Unscorable);
    }
    samples(round, requested)?;
    match analysis.get("decision") {
        Some(v) if v == "not_model" => {
            if !analysis["results"].as_array().is_some_and(Vec::is_empty)
                || !(analysis["prediction"].is_null() || analysis["prediction"] == "")
                || !analysis["probability"].is_null()
            {
                return Err(Reason::InvalidPrediction);
            }
            return Ok(None);
        }
        Some(v) if v != "scored" && v != "model" => return Err(Reason::Unscorable),
        _ => {}
    }
    if !matches!(
        analysis["probability_status"].as_str(),
        Some("reference_calibrated" | "calibrated")
    ) {
        return Err(Reason::Uncalibrated);
    }
    let confidence = probability(&analysis["probability"])?;
    let prediction = analysis["prediction"]
        .as_str()
        .and_then(model)
        .ok_or(Reason::InvalidPrediction)?;
    let ranked = analysis["results"]
        .as_array()
        .filter(|a| (1..=MAX_CANDIDATES).contains(&a.len()))
        .ok_or(Reason::InvalidPrediction)?;
    let first = &ranked[0];
    if first["model"].as_str().and_then(model).as_deref() != Some(&prediction)
        || probability(&first["probability"])? != confidence
    {
        return Err(Reason::InvalidPrediction);
    }
    for candidate in &ranked[1..] {
        if !candidate.is_object()
            || (!candidate["probability"].is_null()
                && probability(&candidate["probability"])? >= confidence)
        {
            return Err(Reason::InvalidPrediction);
        }
    }
    let matches = matches_expected(&prediction, analysis, first, expected)?;
    Ok(Some(Vote {
        prediction,
        probability: confidence,
        matches,
    }))
}
