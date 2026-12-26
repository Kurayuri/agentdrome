pub use agentdrome_metrics::Metric;
use agentdrome_metrics::{Observation, TargetRef};
use anyhow::Result;
use chrono::Utc;
use serde_json::Value;
use uuid::Uuid;

/// Percent always means used. Absence of data is never reported as zero use.
pub fn metric(key: String, label: String, percent: Option<f64>, reset_at: Option<i64>) -> Metric {
    Metric {
        key,
        label,
        percent,
        reset_at,
        used: None,
        remaining: None,
        total: None,
        unit: None,
    }
}

pub fn observation(app: &str, provider: &str, status: &str, metrics: Vec<Metric>) -> Result<Value> {
    let event = Observation {
        target: None,
        id: Uuid::new_v4().to_string(),
        app: app.into(),
        at: Utc::now().timestamp(),
        provider: provider.into(),
        status: status.into(),
        metrics,
    };
    event.validate()?;
    Ok(serde_json::to_value(event)?)
}

/// A failed measurement can report the originally observed binding, never
/// a replacement account's counters. Preserve the failure for freshness checks.
pub fn current_observation(
    node: &str,
    app: &str,
    pool: &str,
    plan: Option<&str>,
    measurement: Result<Vec<Metric>, &'static str>,
) -> Result<Value> {
    let (status, metrics) = match measurement {
        Ok(metrics) => ("ok", metrics),
        Err(reason) => (reason, vec![]),
    };
    let target = TargetRef::current_native(node, app, pool, plan);
    let event = Observation::for_target(app, target, "native", status, metrics)?;
    Ok(serde_json::to_value(event)?)
}
