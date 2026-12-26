//! Append-only JSONL measurements. Model metadata and identifiers are
//! opt-in fields. Do not persist the surrounding message or error details.
use super::{cache::Sink, count, event, files, key, model};
use agentdrome_metrics::{Usage, observed};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn parse(app: &str, path: &Path, sink: &mut Sink<'_>) -> Result<()> {
    let mut pi_header = false;
    let session = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .and_then(key);
    let complete = files::lines(path, |v| {
        match app {
            "claude" if v["type"] == "assistant" => {
                let finalized = v["message"]["stop_reason"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty());
                let stamp = timestamp(&v["timestamp"]);
                sink.emit(claude(&v), i64::from(finalized), stamp.unwrap_or_default())?;
            }
            "pi" if !pi_header => {
                ensure!(
                    v["type"] == "session" && v["id"].as_str().and_then(key).is_some(),
                    "invalid Pi header"
                );
                pi_header = true;
            }
            "pi" if v["type"] == "session" => anyhow::bail!("multiple Pi headers"),
            "pi" if v["type"] == "message" && v["message"]["role"] == "assistant" => {
                sink.emit(pi(&v, "assistant"), 0, 0)?;
            }
            "pi" if matches!(v["type"].as_str(), Some("branch_summary" | "compaction"))
                && v.get("usage").is_some() =>
            {
                // These entries carry their own token counts. Never walk
                // nested summaries or retained copies of earlier messages.
                sink.emit(pi(&v, v["type"].as_str().unwrap_or_default()), 0, 0)?;
            }
            "pi" if v.get("usage").is_some()
                || v["message"].get("usage").is_some()
                || v["message"]["details"]["results"].is_array() =>
            {
                // Tool projections can repeat child sessions. Never follow
                // their sessionFile references or bill an aggregate as a call.
                sink.deferred = true;
            }
            "grokbuild" if v["method"] == "_x.ai/session/update" => {
                let update = &v["params"]["update"];
                if update["sessionUpdate"] == "turn_completed" {
                    let session = session.context("invalid Grok session")?;
                    let prompt = update["prompt_id"].as_str().and_then(key);
                    let usage = &update["usage"];
                    if let Some(models) = usage["modelUsage"].as_object().filter(|m| !m.is_empty())
                    {
                        for (name, data) in models {
                            let at = timestamp(&v["timestamp"]);
                            sink.emit(
                                grok(session, prompt, name, data, at),
                                0,
                                at.unwrap_or_default(),
                            )?;
                        }
                    } else {
                        // A top-level fallback could become a second row
                        // when per-model data arrives later.
                        sink.deferred = true;
                    }
                }
            }
            _ => (),
        }
        Ok(())
    })?;
    if !complete || (app == "pi" && !pi_header) {
        sink.deferred = true;
    }
    Ok(())
}

// Numeric timestamps in Pi and Grok logs are epoch seconds or milliseconds.
fn timestamp(value: &Value) -> Option<i64> {
    match value.as_i64() {
        Some(n) if n > 100_000_000_000 => Some(n),
        Some(n) => n.checked_mul(1000),
        None => Some(
            DateTime::parse_from_rfc3339(value.as_str()?)
                .ok()?
                .timestamp_millis(),
        ),
    }
}

fn claude(v: &Value) -> Option<Usage> {
    let message = &v["message"];
    let id = key(message["id"].as_str()?)?;
    let u = &message["usage"];
    let tokens = [
        count(&u["input_tokens"])?,
        count(&u["output_tokens"])?,
        count(&u["cache_read_input_tokens"])?,
        count(&u["cache_creation_input_tokens"])?,
    ];
    let mut row = event(
        "claude",
        format!("session:{id}"),
        timestamp(&v["timestamp"])? / 1000,
        tokens,
        message["model"].as_str(),
    )?;
    row.provider = "_session".into();
    row.source = "session_log".into();
    row.tier = observed::response_tier(message);
    row.tier_source = row.tier.as_ref().map(|_| "response".to_owned());
    let metadata = row.metadata.as_mut()?;
    metadata.request_id = observed::response_ref(&message["id"]);
    metadata.response_model.clone_from(&row.pricing_model);
    metadata.response_tier.clone_from(&row.tier);
    Some(row)
}

/// The existing importer's Pi v3 domain uses length-prefixed, typed fields.
/// Session and file names are deliberately excluded: forks copy earlier entries.
fn pi_id(id: &str, kind: &str, stamp: &Value) -> Option<String> {
    let mut hash = Sha256::new();
    let mut field = |s: &str| {
        hash.update((s.len() as u64).to_be_bytes());
        hash.update(s.as_bytes());
    };
    field("pi-session-request-v3");
    field(kind);
    field(id);
    if let Some(s) = stamp.as_str() {
        field("string");
        field(s);
    } else {
        field("number");
        field(&stamp.as_i64()?.to_string());
    }
    Some(format!("pi_session:{:x}", hash.finalize()))
}

fn pi(v: &Value, kind: &str) -> Option<Usage> {
    let (message, u) = if kind == "assistant" {
        (&v["message"], &v["message"]["usage"])
    } else {
        (&Value::Null, &v["usage"])
    };
    let tokens = [
        count(&u["input"])?,
        count(&u["output"])?,
        count(&u["cacheRead"])?,
        count(&u["cacheWrite"])?,
    ];
    let name = message["model"].as_str();
    let actual = message["responseModel"].as_str();
    let at = timestamp(&v["timestamp"])? / 1000;
    let id = pi_id(key(v["id"].as_str()?)?, kind, &v["timestamp"])?;
    let mut row = event("pi", id, at, tokens, actual.or(name))?;
    row.request_model = name.and_then(model);
    let metadata = row.metadata.as_mut()?;
    metadata.response_model = actual.and_then(model);
    metadata.request_id = observed::response_ref(&message["responseId"]);
    if let Some(reason @ ("aborted" | "error")) = message["stopReason"].as_str() {
        metadata.outcome = Some(
            if reason == "aborted" {
                "cancelled"
            } else {
                "failed"
            }
            .to_owned(),
        );
        row.success_count = Some(0);
    }
    Some(row)
}

fn grok(
    session: &str,
    prompt: Option<&str>,
    name: &str,
    u: &Value,
    stamp: Option<i64>,
) -> Option<Usage> {
    // One completed prompt's total per model, not a delta or one request
    // per loop. Reasoning is already part of output. No cache creation
    // dimension exists in this format.
    let name = model(name)?;
    let id = format!("grok_session:{session}:{}:{name}", prompt?);
    let cached = count(&u["cachedReadTokens"])?;
    let fresh = count(&u["inputTokens"])?.checked_sub(cached)?;
    let output = count(&u["outputTokens"])?;
    if u.get("cachedWriteTokens")
        .is_some_and(|n| n.as_u64() != Some(0))
        || u.get("reasoningTokens")
            .is_some_and(|n| !matches!(count(n),Some(r) if r <= output))
    {
        return None;
    }
    let mut row = event(
        "grokbuild",
        id,
        stamp? / 1000,
        [fresh, output, cached, 0],
        Some(&name),
    )?;
    row.provider = "_grok_session".into();
    row.source = "grok_session".into();
    Some(row)
}
