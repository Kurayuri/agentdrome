//! Validate and project official CLI quota data using the same units on every OS.
use agentdrome_agent_adapter::quota::{Metric, metric};
use anyhow::{Context as _, Result, ensure};
use chrono::DateTime;
use serde_json::Value;

pub(crate) fn parse(data: &Value) -> Result<Vec<Metric>> {
    if let Some(status) = data["status"].as_str() {
        ensure!(status == "SUCCESS", "Antigravity quota query failed");
    }
    let groups = data
        .pointer("/command/data/groups")
        .or_else(|| data.get("groups"))
        .and_then(Value::as_array)
        .context("missing Antigravity quota groups")?;
    let mut metrics = vec![];
    for group in groups {
        let name = label(&group["name"]).unwrap_or("Antigravity");
        for bucket in group["buckets"]
            .as_array()
            .context("missing Antigravity quota buckets")?
        {
            let key = bucket["id"].as_str().context("missing quota bucket ID")?;
            ensure!(
                !key.is_empty()
                    && key.len() <= 128
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)),
                "invalid quota bucket ID"
            );
            let window = label(&bucket["window"]).unwrap_or(key);
            let reset = bucket["reset_time"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|date| date.timestamp())
                .filter(|n| *n > 0);
            let fraction = bucket["remaining_fraction"].as_f64();
            if let Some(n) = fraction {
                ensure!((0.0..=1.0).contains(&n), "invalid remaining quota fraction");
            }
            let mut item = metric(
                key.into(),
                format!("{name} {window}"),
                fraction.map(|n| 100.0 - n * 100.0),
                reset,
            );
            if let Some(remaining) = bucket["remaining_count"].as_f64() {
                ensure!(remaining >= 0.0, "invalid remaining quota count");
                item.remaining = Some(remaining);
                item.unit = Some("requests".into());
            }
            if item.percent.is_some() || item.remaining.is_some() {
                metrics.push(item);
            }
        }
    }
    Ok(metrics)
}

fn label(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    (!text.trim().is_empty()
        && text.len() <= 96
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " ()_:.+-".contains(c)))
    .then_some(text)
}
