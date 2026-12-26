use super::{daemon::Daemon, rpc::Rpc};
use agentdrome_agent_adapter::quota::{Metric, metric, observation};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub fn collect() -> Result<Value> {
    let Ok((mut client, _)) = Daemon::installed().connect() else {
        return observation("codex", "unknown", "unavailable", vec![]);
    };
    let Ok(before) = client.request("account/read", json!({"refreshToken":false})) else {
        return observation("codex", "unknown", "unavailable", vec![]);
    };
    if !matches!(
        before["account"]["type"].as_str(),
        Some("chatgpt" | "chatgptAuthTokens")
    ) {
        return observation("codex", "unknown", "unsupported", vec![]);
    }
    let Ok(data) = client.request("account/rateLimits/read", Value::Null) else {
        return observation("codex", "native", "unavailable", vec![]);
    };
    if client
        .request("account/read", json!({"refreshToken":false}))
        .ok()
        .as_ref()
        != Some(&before)
    {
        return observation("codex", "unknown", "unavailable", vec![]);
    }
    let metrics = parse(&data)?;
    let status = if metrics.is_empty() {
        "unavailable"
    } else {
        "ok"
    };
    observation("codex", "native", status, metrics)
}

fn parse(data: &Value) -> Result<Vec<Metric>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multi_bucket_supersedes_single_view() {
        let data = json!({"rateLimits":{"primary":{"usedPercent":1}},
            "rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":75,"resetsAt":24000},
                "secondary":{"usedPercent":49.5,"windowDurationMins":30}},
                "other":{"primary":{"usedPercent":0}}}});
        let metrics = parse(&data).unwrap();
        assert_eq!(metrics.len(), 3);
        assert_eq!(metrics[0].reset_at, Some(24000));
        assert_eq!(metrics[1].percent, Some(49.5));
        assert_eq!(metrics[2].key, "other.primary");
        assert!(parse(&json!({"rateLimits":{"primary":{"usedPercent":-5}}})).is_err());
        assert!(parse(&json!({})).unwrap().is_empty());
    }
}
