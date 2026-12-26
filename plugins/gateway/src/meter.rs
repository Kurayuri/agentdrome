//! Passive, bounded observation of a successful upstream response. A malformed
//! or incomplete sample never delays retries or changes the bytes forwarded.
use agentdrome_metrics::{CostKind, Usage};
use serde_json::Value;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Counts {
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
}
struct Sample {
    counts: Counts,
    model: Option<String>,
    tier: Option<String>,
    effort: Option<String>,
}

// Only token counts and bounded identifiers may cross into telemetry. Never
// retain a prompt, completion, tool call, session id, or arbitrary metadata.
fn label(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/".contains(&b)))
    .then(|| value.to_owned())
}

fn optional(value: &Value) -> Option<u64> {
    if value.is_null() {
        Some(0)
    } else {
        value.as_u64()
    }
}

fn responses(value: &Value) -> Option<Sample> {
    let v = match value["type"].as_str() {
        Some("response.completed" | "response.incomplete") => &value["response"],
        Some(_) => return None,
        None => value,
    };
    let usage = &v["usage"];
    let details = &usage["input_tokens_details"];
    let cache_read = optional(&details["cached_tokens"])?;
    let cache_write = optional(&details["cache_write_tokens"])?;
    let input = usage["input_tokens"]
        .as_u64()?
        .checked_sub(cache_read)?
        .checked_sub(cache_write)?;
    Some(Sample {
        counts: Counts {
            input,
            output: usage["output_tokens"].as_u64()?,
            cache_read,
            cache_write,
        },
        model: v["model"].as_str().and_then(label),
        tier: v["service_tier"].as_str().and_then(label),
        effort: v["reasoning"]["effort"].as_str().and_then(label),
    })
}

fn gemini(v: &Value) -> Option<Sample> {
    let usage = &v["usageMetadata"];
    let cache_read = optional(&usage["cachedContentTokenCount"])?;
    let input = usage["promptTokenCount"]
        .as_u64()?
        .checked_sub(cache_read)?
        .checked_add(optional(&usage["toolUsePromptTokenCount"])?)?;
    let output = optional(&usage["candidatesTokenCount"])?
        .checked_add(optional(&usage["thoughtsTokenCount"])?)?;
    // In streaming responses the first event can report input alone.
    if usage["candidatesTokenCount"].is_null() && usage["thoughtsTokenCount"].is_null() {
        return None;
    }
    Some(Sample {
        counts: Counts {
            input,
            output,
            cache_read,
            cache_write: 0,
        },
        model: v["modelVersion"].as_str().and_then(label),
        tier: usage["serviceTier"].as_str().and_then(label),
        effort: None,
    })
}

pub struct Meter {
    gemini: bool,
    request_model: Option<String>,
    at: i64,
    start: Instant,
    first_token_ms: Option<u64>,
    buffer: Vec<u8>,
    event: Vec<u8>,
    overflow: bool,
    sample: Option<Sample>,
    response_model: Option<String>,
    response_tier: Option<String>,
    completed: bool,
}

impl Meter {
    pub fn new(protocol: &str, path: &str, request: &Value) -> Self {
        let gemini = protocol == "gemini";
        let request_model = if gemini {
            path.split_once("/models/")
                .and_then(|(_, tail)| tail.split_once(':'))
                .and_then(|(model, _)| label(model))
        } else {
            request["model"].as_str().and_then(label)
        };
        Self {
            gemini,
            request_model,
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            start: Instant::now(),
            first_token_ms: None,
            buffer: Vec::new(),
            event: Vec::new(),
            overflow: false,
            sample: None,
            response_model: None,
            response_tier: None,
            completed: false,
        }
    }
    pub fn terminal(&self) -> bool {
        self.completed && self.sample.is_some()
    }
    fn observe(&mut self, item: &Value) {
        if !item.is_object() {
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
            item["type"] == "response.output_text.delta" && item["delta"].is_string()
        };
        if self.first_token_ms.is_none() && delta {
            self.first_token_ms = Some(self.start.elapsed().as_millis() as u64);
        }
        // Gemini streaming chunks carry cumulative counters. Take the last
        // observation, never the sum of intermediate chunks.
        if self.gemini {
            self.completed |= item["candidates"].as_array().is_some_and(|candidates| {
                !candidates.is_empty() && candidates.iter().all(|c| c["finishReason"].is_string())
            });
            if let Some(model) = item["modelVersion"].as_str().and_then(label) {
                self.response_model = Some(model);
            }
            if let Some(tier) = item["usageMetadata"]["serviceTier"]
                .as_str()
                .and_then(label)
            {
                self.response_tier = Some(tier);
            }
            if delta || item.get("usageMetadata").is_some() {
                self.sample = gemini(item);
            }
        } else if let Some(sample) = responses(item) {
            self.completed = matches!(
                item["type"].as_str(),
                Some("response.completed" | "response.incomplete")
            );
            self.sample = Some(sample);
        }
    }
    fn end_event(&mut self) {
        if self.overflow {
            self.sample = None;
        } else if !self.event.is_empty() && self.event.trim_ascii() != b"[DONE]" {
            if let Ok(event) = serde_json::from_slice::<Value>(&self.event) {
                self.observe(&event);
            } else {
                self.sample = None;
            }
        }
        self.overflow = false;
        self.event.clear();
    }
    fn line(&mut self) {
        let line = self.buffer.strip_suffix(b"\r").unwrap_or(&self.buffer);
        if line.is_empty() {
            self.end_event();
        } else if let Some(data) = line.strip_prefix(b"data:") {
            if self.event.len() + data.len() >= LIMIT {
                self.overflow = true;
            } else if !self.overflow {
                self.event
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                self.event.push(b'\n');
            }
        }
        self.buffer.clear();
    }
    pub fn append(&mut self, bytes: &[u8], stream: bool) {
        if !stream {
            if self.buffer.len() + bytes.len() > LIMIT {
                self.overflow = true;
            } else if !self.overflow {
                self.buffer.extend_from_slice(bytes);
            }
            return;
        }
        for fragment in bytes.split_inclusive(|b| *b == b'\n') {
            let data = fragment.strip_suffix(b"\n").unwrap_or(fragment);
            if self.buffer.len() + data.len() > LIMIT {
                self.overflow = true;
                // Distinguish an overlarge non-empty line from a delimiter.
                self.buffer.clear();
                self.buffer.push(b'!');
            } else {
                self.buffer.extend_from_slice(data);
            }
            if data.len() != fragment.len() {
                self.line();
            }
        }
    }
    pub fn finish(mut self, provider: &str, status: u16, stream: bool) -> Option<Usage> {
        if stream {
            if !self.buffer.is_empty() {
                self.line();
            }
            self.end_event();
        } else if !self.overflow {
            let body: Value = serde_json::from_slice(&self.buffer).ok()?;
            if self.gemini && body.is_array() {
                for item in body.as_array()? {
                    self.observe(item);
                }
            } else {
                self.observe(&body);
            }
            self.first_token_ms = None;
        }
        let mut sample = self.sample?;
        sample.tier = sample.tier.or(self.response_tier);
        sample.model = sample.model.or(self.response_model);
        let counts = sample.counts;
        let usage = Usage {
            id: format!("gateway:{}", Uuid::new_v4()),
            app: if self.gemini { "agy" } else { "codex" }.into(),
            provider: provider.to_owned(),
            at: self.at,
            source: "gateway".into(),
            model: sample
                .model
                .or_else(|| self.request_model.clone())
                .unwrap_or_else(|| "unknown".to_owned()),
            request_model: self.request_model,
            pricing_model: None,
            input: counts.input,
            output: counts.output,
            cache_read: counts.cache_read,
            cache_write: counts.cache_write,
            tier_source: sample.tier.as_ref().map(|_| "response".into()),
            tier: sample.tier,
            effort: sample.effort,
            cost_usd: None,
            cost_kind: CostKind::Unknown,
            requests: 1,
            end: None,
            latency_ms: Some(self.start.elapsed().as_millis() as u64),
            first_token_ms: self.first_token_ms,
            status_code: Some(status),
            revision: 0,
            success_count: Some(1),
            avg_latency_ms: None,
        };
        usage.validate().ok()?;
        Some(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fragmented_stream_uses_actual_tier_and_ignores_text() {
        let stream = concat!(
            "event: response.output_text.delta\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"secret\"}\r\n\r\n",
            "data: {\"type\":\"response.completed\",\n",
            "data: \"response\":{\"model\":\"actual\",\"service_tier\":\"priority\",\"usage\":",
            "{\"input_tokens\":50,\"input_tokens_details\":{\"cached_tokens\":15,\"cache_write_tokens\":5},",
            "\"output_tokens\":9}}}\n\ndata: [DONE]\n\n"
        );
        for size in [1, 2, 3, 16, 63, 300, 1024] {
            let mut meter = Meter::new(
                "responses",
                "v1/responses",
                &json!({"model":"asked","service_tier":"default"}),
            );
            for chunk in stream.as_bytes().chunks(size) {
                meter.append(chunk, true);
            }
            let report = meter.finish("fixture", 200, true).unwrap();
            assert_eq!(report.tier.as_deref(), Some("priority"));
            assert_eq!(report.tier_source.as_deref(), Some("response"));
            assert_eq!(
                (
                    report.input,
                    report.cache_read,
                    report.cache_write,
                    report.output
                ),
                (30, 15, 5, 9)
            );
            assert_eq!(report.model, "actual");
            assert!(report.first_token_ms.is_some());
            assert!(!serde_json::to_string(&report).unwrap().contains("secret"));
        }
    }
    #[test]
    fn gemini_cumulative_tokens_are_never_summed() {
        let mut meter = Meter::new(
            "gemini",
            "v1beta/models/test:streamGenerateContent",
            &json!({}),
        );
        for n in [1, 2, 5] {
            let item = json!({"usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":4,
                "thoughtsTokenCount":3,"toolUsePromptTokenCount":1,"candidatesTokenCount":n,"serviceTier":"flex"}});
            meter.append(format!("data: {item}\n\n").as_bytes(), true);
        }
        let report = meter.finish("provider", 200, true).unwrap();
        assert_eq!((report.input, report.output, report.cache_read), (9, 8, 4));
        assert_eq!(report.tier.as_deref(), Some("flex"));
        assert_eq!(report.model, "test");
    }
    #[test]
    fn gemini_partial_or_invalid_counter_cannot_replace_a_final_sample() {
        let mut meter = Meter::new("gemini", "v1/models/demo:generateContent", &Value::Null);
        let start = json!({"modelVersion":"measured","usageMetadata":{"serviceTier":"priority",
            "promptTokenCount":4,"totalTokenCount":4}});
        meter.observe(&start);
        assert!(meter.sample.is_none());
        let complete = json!({"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":7}});
        meter.observe(&complete);
        meter.observe(&json!({"usageMetadata":{"promptTokenCount":4,"cachedContentTokenCount":6,"candidatesTokenCount":9}}));
        assert!(meter.sample.is_none());
        meter.observe(&complete);
        let usage = meter.finish("demo", 200, true).unwrap();
        assert_eq!(usage.model, "measured");
        assert_eq!(usage.tier.as_deref(), Some("priority"));
    }
    #[test]
    fn missing_or_inconsistent_usage_is_not_zero() {
        for body in [
            json!({}),
            json!({"usage":{"input_tokens":3,"output_tokens":1,
                "input_tokens_details":{"cached_tokens":4}}}),
        ] {
            let mut meter = Meter::new(
                "responses",
                "v1/responses",
                &json!({"service_tier":"priority"}),
            );
            meter.append(body.to_string().as_bytes(), false);
            assert!(meter.finish("provider", 200, false).is_none());
        }
        let mut meter = Meter::new(
            "responses",
            "v1/responses",
            &json!({"service_tier":"priority"}),
        );
        meter.append(br#"{"usage":{"input_tokens":4,"output_tokens":2}}"#, false);
        let report = meter.finish("provider", 200, false).unwrap();
        assert!(report.tier.is_none() && report.tier_source.is_none());
    }
    #[test]
    fn oversized_event_does_not_poison_the_next() {
        let mut meter = Meter::new("responses", "v1/responses", &Value::Null);
        meter.append(&vec![1; LIMIT + 1], true);
        meter.append(b"\n\n", true);
        meter.append(
            b"data: {\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}\n\n",
            true,
        );
        assert_eq!(meter.finish("provider", 200, true).unwrap().input, 2);
    }
}
