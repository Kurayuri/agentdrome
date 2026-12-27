//! Validate and project official CLI quota data using the same units on every OS.
use agentdrome_agent_adapter::quota::{Metric, metric};
use anyhow::{Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) fn plan(account: &Value) -> Option<&str> {
    account["account"]["planType"].as_str().filter(|v| {
        matches!(
            *v,
            "free" | "go" | "plus" | "pro" | "business" | "team" | "enterprise" | "edu"
        )
    })
}

pub(crate) fn pool_ref(node: &str, id: &str) -> String {
    let digest = Sha256::digest(format!("codex\0{node}\0{id}").as_bytes());
    format!("native:{digest:x}")
}

pub(crate) fn parse(data: &Value) -> Result<Vec<Metric>> {
    let mut metrics = Vec::new();
    if let Some(limits) = data["rateLimitsByLimitId"]
        .as_object()
        .filter(|map| !map.is_empty())
    {
        for (id, limit) in limits {
            bucket(&mut metrics, id, limit)?;
        }
    } else {
        let limit = &data["rateLimits"];
        bucket(
            &mut metrics,
            limit["limitId"].as_str().unwrap_or("codex"),
            limit,
        )?;
    }
    Ok(metrics)
}

fn bucket(metrics: &mut Vec<Metric>, id: &str, limit: &Value) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 160
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)),
        "invalid quota limit ID"
    );
    for slot in ["primary", "secondary"] {
        let entry = &limit[slot];
        if entry.is_null() {
            continue;
        }
        let percent = entry["usedPercent"].as_f64();
        ensure!(
            percent.is_some_and(|n| (0.0..=100.0).contains(&n)),
            "invalid quota percentage"
        );
        let label = match entry["windowDurationMins"].as_u64() {
            Some(duration) => format!("{id} {duration} min"),
            None => format!("{id} {slot}"),
        };
        let reset = entry["resetsAt"].as_i64().filter(|n| *n > 0);
        metrics.push(metric(format!("{id}.{slot}"), label, percent, reset));
    }
    Ok(())
}
