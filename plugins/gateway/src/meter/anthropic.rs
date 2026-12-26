//! Messages reports uncached input separately from both cache categories.
//! Streaming input usually arrives in message_start, cumulative output in
//! message_delta. The initial output estimate must never be billed as final.
use super::{Counts, Meter, optional};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Progress {
    input: Option<Counts>,
    final_counts: Option<Counts>,
}

fn input(usage: &Value, previous: Option<Counts>) -> Option<Counts> {
    let input = match usage.get("input_tokens") {
        Some(n) => n.as_u64()?,
        None => previous?.input,
    };
    let cache_read = match usage.get("cache_read_input_tokens") {
        Some(n) => n.as_u64()?,
        None => previous.unwrap_or_default().cache_read,
    };
    // A provider may report both the aggregate and its TTL components.
    // Do not add a breakdown on top of the aggregate.
    let cache_write = match usage.get("cache_creation_input_tokens") {
        Some(n) => n.as_u64()?,
        None => match usage.get("cache_creation") {
            None => previous.unwrap_or_default().cache_write,
            Some(parts) if parts.is_object() => optional(parts, "ephemeral_5m_input_tokens")?
                .checked_add(optional(parts, "ephemeral_1h_input_tokens")?)?,
            _ => return None,
        },
    };
    Some(Counts {
        input,
        cache_read,
        cache_write,
        output: 0,
    })
}

fn counts(usage: &Value, prior: Option<Counts>) -> Option<Counts> {
    Some(Counts {
        output: usage["output_tokens"].as_u64()?,
        ..input(usage, prior)?
    })
}

fn content(block: &Value) -> bool {
    ["text", "thinking", "partial_json"]
        .iter()
        .any(|field| block[*field].as_str().is_some_and(|s| !s.is_empty()))
        || (matches!(block["type"].as_str(), Some("tool_use" | "server_tool_use"))
            && block["name"].as_str().is_some_and(|s| !s.is_empty()))
}

impl Meter {
    pub(super) fn observe_anthropic(&mut self, item: &Value, event: Option<&str>) {
        let reason = item["stop_reason"]
            .as_str()
            .or_else(|| item["delta"]["stop_reason"].as_str());
        if event == Some("error") || !item["error"].is_null() || reason == Some("error") {
            self.outcome = Some("failed");
        } else if matches!(reason, Some("cancelled" | "canceled")) {
            self.outcome = Some("cancelled");
        }
        if self.terminal() {
            self.sample = counts(&item["usage"], self.anthropic.input);
            return;
        }
        match event {
            Some("message_start") => {
                let message = &item["message"];
                self.metadata(message, "model", "id");
                self.anthropic = Progress {
                    input: input(&message["usage"], None),
                    final_counts: None,
                };
            }
            Some("content_block_start" | "content_block_delta") => {
                self.anthropic.final_counts = None;
                if content(&item["content_block"]) || content(&item["delta"]) {
                    self.first_token();
                }
            }
            Some("message_delta") => {
                self.metadata(item, "model", "id");
                if let Some(usage) = item.get("usage") {
                    self.anthropic.input = input(usage, self.anthropic.input);
                    self.anthropic.final_counts = counts(usage, self.anthropic.input);
                }
            }
            Some("message_stop") => {
                self.sample = match item.get("usage") {
                    Some(usage) => counts(usage, self.anthropic.input),
                    None => self.anthropic.final_counts,
                };
                self.outcome = Some("success");
            }
            Some("message") | None => {
                self.metadata(item, "model", "id");
                self.sample = counts(&item["usage"], None);
                if reason.is_some() || item["content"].is_array() {
                    self.outcome = Some("success");
                }
            }
            _ => (),
        }
    }
}
