//! Passive accounting for submitted requests. The stream parser is bounded.
//! Only counters and allowlisted identifiers ever reach the local ledger.
mod frames;
mod report;

use agentdrome_metrics::{Evidence, UsageMetadata, observed};
use frames::Frames;
use serde_json::Value;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Default, Clone, Copy)]
struct Counts {
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
}

fn optional(value: &Value) -> Option<u64> {
    if value.is_null() {
        Some(0)
    } else {
        value.as_u64()
    }
}

fn responses(usage: &Value) -> Option<Counts> {
    let details = &usage["input_tokens_details"];
    let cache_read = optional(&details["cached_tokens"])?;
    let cache_write = optional(&details["cache_write_tokens"])?;
    let input = usage["input_tokens"]
        .as_u64()?
        .checked_sub(cache_read)?
        .checked_sub(cache_write)?;
    Some(Counts {
        input,
        output: usage["output_tokens"].as_u64()?,
        cache_read,
        cache_write,
    })
}

fn gemini(usage: &Value) -> Option<Counts> {
    let cache_read = optional(&usage["cachedContentTokenCount"])?;
    let input = usage["promptTokenCount"]
        .as_u64()?
        .checked_sub(cache_read)?
        .checked_add(optional(&usage["toolUsePromptTokenCount"])?)?;
    // The first chunk can report input before any output is known.
    if usage["candidatesTokenCount"].is_null() && usage["thoughtsTokenCount"].is_null() {
        return None;
    }
    let output = optional(&usage["candidatesTokenCount"])?
        .checked_add(optional(&usage["thoughtsTokenCount"])?)?;
    Some(Counts {
        input,
        output,
        cache_read,
        cache_write: 0,
    })
}

pub struct Target<'a> {
    pub provider: &'a str,
    pub account: &'a str,
    pub revision: u64,
}

pub struct Meter {
    id: String,
    gemini: bool,
    // A Gemini candidate can finish before a separate usage-only trailer.
    gemini_finished: bool,
    request_model: Option<String>,
    effort: Option<String>,
    at: i64,
    start: Instant,
    first_token_ms: Option<u64>,
    frames: Frames,
    sample: Option<Counts>,
    meta: UsageMetadata,
    outcome: Option<&'static str>,
    changed: bool,
}

impl Meter {
    pub fn new(protocol: &str, path: &str, request: &Value, target: Target<'_>) -> Self {
        let gemini = protocol == "gemini";
        let request_model = if gemini {
            path.split_once("/models/")
                .and_then(|(_, tail)| tail.split_once(':'))
                .and_then(|(model, _)| observed::model(model))
        } else {
            request["model"].as_str().and_then(observed::model)
        };
        Self {
            id: format!("gateway:{}", Uuid::new_v4()),
            gemini,
            gemini_finished: false,
            request_model,
            effort: observed::effort(request),
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            start: Instant::now(),
            first_token_ms: None,
            frames: Frames::default(),
            sample: None,
            meta: UsageMetadata {
                source_ref: Some("gateway".into()),
                provider_ref: Some(target.provider.into()),
                provider_revision: Some(target.revision.to_string()),
                account_ref: Some(target.account.into()),
                evidence: Evidence::Verified,
                request_tier: observed::request_tier(request),
                ..UsageMetadata::default()
            },
            outcome: None,
            changed: false,
        }
    }

    pub fn terminal(&self) -> bool {
        self.outcome.is_some()
    }

    pub fn changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn metadata(&mut self, data: &Value, model: &str, id: &str) {
        if let Some(name) = data[model].as_str().and_then(observed::model)
            && self.meta.response_model.as_ref() != Some(&name)
        {
            self.meta.response_model = Some(name);
            self.changed = true;
        }
        if let Some(tier) = observed::response_tier(data)
            && self.meta.response_tier.as_ref() != Some(&tier)
        {
            self.meta.response_tier = Some(tier);
            self.changed = true;
        }
        if self.meta.request_id.is_none()
            && let Some(id) = observed::response_ref(&data[id])
        {
            self.meta.request_id = Some(id);
            self.changed = true;
        }
        if self.effort.is_none() {
            self.effort = observed::effort(data);
        }
    }

    fn observe(&mut self, item: &Value) {
        if !item.is_object() || self.terminal() {
            return;
        }
        let delta = if self.gemini {
            item["candidates"].as_array().is_some_and(|a| {
                a.iter().any(|c| {
                    c["content"]["parts"]
                        .as_array()
                        .is_some_and(|parts| !parts.is_empty())
                })
            })
        } else {
            matches!(
                item["type"].as_str(),
                Some("response.output_text.delta" | "response.function_call_arguments.delta")
            ) && item["delta"].as_str().is_some_and(|s| !s.is_empty())
        };
        if self.first_token_ms.is_none() && delta {
            self.first_token_ms = Some(self.start.elapsed().as_millis() as u64);
            self.changed = true;
        }
        if self.gemini {
            self.metadata(item, "modelVersion", "responseId");
            let complete = item["candidates"].as_array().is_some_and(|candidates| {
                !candidates.is_empty()
                    && candidates
                        .iter()
                        .all(|c| c["finishReason"].as_str().is_some_and(|s| !s.is_empty()))
            });
            // Counts are cumulative. Discard provisional counts after more
            // content arrives. A trailer can contain the final usage alone.
            if delta || complete || item.get("usageMetadata").is_some() {
                self.sample = gemini(&item["usageMetadata"]);
                self.gemini_finished = complete || (self.gemini_finished && !delta);
                // Let the host retain this completed result if the client
                // closes now. Continue listening for cumulative usage.
                self.changed |= self.gemini_finished;
            }
            if item.get("error").is_some_and(|v| !v.is_null()) {
                self.sample = None;
                self.gemini_finished = false;
                self.outcome = Some("failed");
            }
            return;
        }
        let event = item["type"].as_str();
        let response = item.get("response").unwrap_or(item);
        if event.is_none() || item["response"].is_object() {
            self.metadata(response, "model", "id");
        }
        self.outcome = match event.or_else(|| response["status"].as_str()) {
            Some("response.completed" | "completed") => Some("success"),
            Some("response.incomplete" | "incomplete") => Some("incomplete"),
            Some("response.failed" | "failed" | "error") => Some("failed"),
            Some("response.cancelled" | "response.canceled" | "cancelled" | "canceled") => {
                Some("cancelled")
            }
            _ if response.get("error").is_some_and(|error| !error.is_null()) => Some("failed"),
            _ => None,
        };
        if self.terminal() || event.is_none() {
            self.sample = responses(&response["usage"]);
        }
    }
}

#[cfg(test)]
mod tests;
