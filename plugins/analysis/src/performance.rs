//! Request-level performance. Daily averages cannot reconstruct the
//! denominators for first-token time or per-request output intervals.
use agentdrome_metrics::Usage;
use serde_json::{Value, json};

#[derive(Default)]
struct Samples {
    count: u64,
    sum: f64,
}

fn ratio(n: u64, d: u64) -> Option<f64> {
    (d > 0).then(|| n as f64 / d as f64)
}

impl Samples {
    fn add(&mut self, value: f64) {
        self.count += 1;
        self.sum += value;
    }

    fn value(&self, requests: u64) -> Value {
        let mean = (self.count > 0).then(|| self.sum / self.count as f64);
        json!({"samples":self.count,"average":mean,"coverage":ratio(self.count,requests)})
    }
}

#[derive(Default)]
pub struct Performance {
    requests: u64,
    prompt_model_groups: u64,
    known_status: u64,
    failed: u64,
    latency: Samples,
    first: Samples,
    interval: Samples,
}

fn success(row: &Usage) -> Option<bool> {
    if let Some(count) = row.success_count {
        return Some(count == 1);
    }
    match row.metadata.as_ref().and_then(|m| m.outcome.as_deref()) {
        Some("success" | "ok" | "completed") => Some(true),
        Some("failed" | "cancelled" | "incomplete" | "error") => Some(false),
        _ => row
            .status_code
            .filter(|s| (200..600).contains(s))
            .map(|s| s < 400),
    }
}

impl Performance {
    pub fn merge(&mut self, other: &Self) {
        self.requests += other.requests;
        self.prompt_model_groups += other.prompt_model_groups;
        self.known_status += other.known_status;
        self.failed += other.failed;
        for (sum, value) in [
            (&mut self.latency, &other.latency),
            (&mut self.first, &other.first),
            (&mut self.interval, &other.interval),
        ] {
            sum.sum += value.sum;
            sum.count += value.count;
        }
    }

    pub fn observe(&mut self, row: &Usage) {
        if row.end.is_some() {
            return;
        }
        if agentdrome_metrics::observed::prompt_model_group(&row.app, &row.source) {
            self.prompt_model_groups += row.requests;
            return;
        }
        self.requests += 1;
        if let Some(ok) = success(row) {
            self.known_status += 1;
            self.failed += u64::from(!ok);
        }
        if let Some(ms) = row.latency_ms {
            self.latency.add(ms as f64);
        }
        if let Some(ms) = row.first_token_ms {
            self.first.add(ms as f64);
        }
        if let (Some(total), Some(first)) = (row.latency_ms, row.first_token_ms)
            && row.tokens_known()
            && row.output >= 2
            && let Some(rest) = total.checked_sub(first)
        {
            self.interval.add(rest as f64 / (row.output - 1) as f64);
        }
    }

    pub fn value(&self) -> Value {
        let mut result = json!({"requests":self.requests,"known_status":self.known_status,"failed":self.failed,
            "failure_rate":ratio(self.failed,self.known_status),"status_coverage":ratio(self.known_status,self.requests),
            "latency_ms":self.latency.value(self.requests),"first_token_ms":self.first.value(self.requests),
            "interval_ms":self.interval.value(self.requests)});
        if self.prompt_model_groups > 0 {
            result["prompt_model_groups"] = self.prompt_model_groups.into();
        }
        result
    }
}
