use super::{Counts, Meter};
use crate::protocol::Protocol;
use agentdrome_metrics::{CostKind, Usage};

impl Meter {
    /// The host keeps one tentative, sanitized observation until finalization.
    /// If the caller disconnects the child can be killed before it sees EOF.
    pub fn provisional(&self, status: Option<u16>) -> Usage {
        if self.finished {
            self.report("success", status, self.sample, Some(self.elapsed()))
        } else {
            self.report("cancelled", status, None, None)
        }
    }

    pub fn failed(&self, status: Option<u16>) -> Usage {
        if self.finished {
            return self.provisional(status);
        }
        self.report("failed", status, None, Some(self.elapsed()))
    }

    pub fn finish(mut self, status: u16, stream: bool) -> Usage {
        self.finish_frames(stream);
        let outcome = if !(200..300).contains(&status) {
            // A structured failure may include valid counters or even a
            // completed marker. The HTTP rejection remains authoritative.
            "failed"
        } else {
            self.outcome
                .unwrap_or(if self.sample.is_some() || self.finished {
                    "success"
                } else {
                    "incomplete"
                })
        };
        self.report(outcome, Some(status), self.sample, Some(self.elapsed()))
    }

    fn elapsed(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn report(
        &self,
        outcome: &str,
        status: Option<u16>,
        sample: Option<Counts>,
        latency_ms: Option<u64>,
    ) -> Usage {
        let mut meta = self.meta.clone();
        meta.outcome = Some(outcome.into());
        meta.tokens_known = sample.is_some();
        let counts = sample.unwrap_or_default();
        let tier = meta
            .response_tier
            .clone()
            .or_else(|| meta.request_tier.clone());
        let pricing_model = meta
            .response_model
            .clone()
            .or_else(|| self.request_model.clone());
        Usage {
            id: self.id.clone(),
            app: if self.protocol == Protocol::Gemini {
                "agy"
            } else {
                "codex"
            }
            .into(),
            provider: meta.provider_ref.clone().expect("resolved provider"),
            at: self.at,
            source: "gateway".into(),
            model: pricing_model
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            request_model: self.request_model.clone(),
            pricing_model,
            input: counts.input,
            output: counts.output,
            cache_read: counts.cache_read,
            cache_write: counts.cache_write,
            tier_source: tier.as_ref().map(|_| {
                if meta.response_tier.is_some() {
                    "response"
                } else {
                    "request"
                }
                .into()
            }),
            tier,
            effort: self.effort.clone(),
            cost_usd: None,
            cost_kind: CostKind::Unknown,
            requests: 1,
            end: None,
            latency_ms,
            first_token_ms: self.first_token_ms,
            status_code: status,
            revision: 0,
            success_count: Some(u64::from(outcome == "success")),
            avg_latency_ms: None,
            metadata: Some(meta),
            quote: None,
        }
    }
}
