//! Chat Completions reports one cumulative usage object for the request.
//! A streaming response can place it after all choices in an empty-choice chunk.
use super::{Counts, Meter, optional};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) struct Choices {
    expected: u64,
    done: BTreeSet<u64>,
}

impl Choices {
    pub fn new(request: &Value) -> Self {
        Self {
            expected: request["n"].as_u64().unwrap_or(1),
            done: BTreeSet::new(),
        }
    }

    fn observe(&mut self, choices: &[Value]) -> bool {
        // Never allocate in proportion to user-supplied n. If an unusually
        // large fan-out is allowed upstream, wait for its final [DONE].
        if !(1..=256).contains(&self.expected) {
            return false;
        }
        for (position, choice) in choices.iter().enumerate() {
            let index = choice["index"].as_u64().unwrap_or(position as u64);
            if index < self.expected {
                if choice["finish_reason"]
                    .as_str()
                    .is_some_and(|r| !r.is_empty())
                {
                    self.done.insert(index);
                } else {
                    self.done.remove(&index);
                }
            }
        }
        self.done.len() as u64 == self.expected
    }
}

fn counts(usage: &Value) -> Option<Counts> {
    let (read, cache_write) = match usage.get("prompt_tokens_details") {
        None => (None, 0),
        Some(details) if details.is_object() => (
            details.get("cached_tokens"),
            optional(details, "cache_write_tokens")?,
        ),
        _ => return None,
    };
    let hit = usage.get("prompt_cache_hit_tokens");
    if read.is_some() && hit.is_some() && read != hit {
        return None;
    }
    let cache_read = match read.or(hit) {
        Some(n) => n.as_u64()?,
        None => 0,
    };
    let input = usage["prompt_tokens"]
        .as_u64()?
        .checked_sub(cache_read)?
        .checked_sub(cache_write)?;
    if let Some(miss) = usage.get("prompt_cache_miss_tokens")
        && miss.as_u64()? != input.checked_add(cache_write)?
    {
        return None;
    }
    // Reasoning and other completion details are subsets of completion_tokens.
    Some(Counts {
        input,
        output: usage["completion_tokens"].as_u64()?,
        cache_read,
        cache_write,
    })
}

fn output(delta: &Value) -> bool {
    let text = |s: &Value| s.as_str().is_some_and(|s| !s.is_empty());
    let call = |f: &Value| text(&f["name"]) || text(&f["arguments"]);
    text(&delta["content"])
        || text(&delta["refusal"])
        || text(&delta["reasoning_content"])
        || call(&delta["function_call"])
        || delta["tool_calls"]
            .as_array()
            .is_some_and(|calls| calls.iter().any(|c| call(&c["function"])))
}

impl Meter {
    pub(super) fn observe_chat(&mut self, item: &Value, event: Option<&str>) {
        self.metadata(item, "model", "id");
        let choices = item["choices"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let reasons = || choices.iter().filter_map(|c| c["finish_reason"].as_str());
        if event == Some("error") || !item["error"].is_null() || reasons().any(|s| s == "error") {
            self.outcome = Some("failed");
        } else if reasons().any(|s| matches!(s, "cancelled" | "canceled")) {
            self.outcome = Some("cancelled");
        }
        if self.terminal() {
            self.sample = counts(&item["usage"]);
            self.finished = false;
            return;
        }
        if choices.iter().any(|c| output(&c["delta"])) {
            self.first_token();
        }
        let previously_finished = self.finished;
        self.finished = self.chat.observe(choices);
        // Discard provisional counters on more content. When stream_options
        // omits usage, a normal stop is still a successful unpriced request.
        if !choices.is_empty() || item.get("usage").is_some() {
            self.sample = if self.finished || choices.is_empty() {
                counts(&item["usage"])
            } else {
                None
            };
        }
        self.changed |= previously_finished || self.finished;
    }
}
