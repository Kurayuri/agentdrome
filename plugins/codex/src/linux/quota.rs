pub(super) mod proof;

use super::{
    daemon::Daemon,
    rpc::{Client, Rejected, Rpc},
};
use agentdrome_agent_adapter::{
    account,
    quota::{Metric, current_observation, metric, observation},
};
use agentdrome_platform::files::read_owned;
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn status(e: anyhow::Error) -> &'static str {
    e.downcast_ref::<Rejected>().map_or("unavailable", |e| e.0)
}

fn read(rpc: &mut impl Rpc) -> Result<Value, &'static str> {
    rpc.request("account/read", json!({"refreshToken":false}))
        .map_err(status)
}

/// A managed home is a user selection. Require evidence from both its
/// scoped daemon and its local login before accepting it as an identity.
fn identity(node: &str, data: &Value, home: Option<&Path>) -> Result<Option<String>, &'static str> {
    match data["account"]["type"].as_str() {
        Some("chatgpt" | "chatgptAuthTokens") => (),
        None if data["requiresOpenaiAuth"] == false => return Err("unsupported"),
        None if data.get("account").is_some_and(Value::is_null) => return Err("auth_expired"),
        _ => return Err("unsupported"),
    }
    let running = data["workspaceRouting"]["chatgptAccountId"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() < 512);
    if let Some(home) = home {
        let local = read_owned(&home.join("auth.json"), 512 * 1024)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .ok_or("unverified")?;
        if running.is_none() || running != local["tokens"]["account_id"].as_str() {
            return Err("unverified");
        }
    }
    Ok(running.map(|id| pool_ref(node, id)))
}

fn pool_ref(node: &str, id: &str) -> String {
    let digest = Sha256::digest(format!("codex\0{node}\0{id}").as_bytes());
    format!("native:{digest:x}")
}

struct Snapshot {
    client: Client,
    account: Value,
    pool: Option<String>,
}

fn snapshot(node: &str, home: Option<&Path>) -> Result<Snapshot, &'static str> {
    let daemon = Daemon::installed();
    let mut client = match home {
        Some(home) => daemon.profile(home).map_err(|_| "unverified")?,
        None => daemon.connect().map_err(status)?.0,
    };
    let account = read(&mut client)?;
    let pool = identity(node, &account, home)?;
    Ok(Snapshot {
        client,
        account,
        pool,
    })
}

fn plan(account: &Value) -> Option<&str> {
    account["account"]["planType"].as_str().filter(|v| {
        matches!(
            *v,
            "free" | "go" | "plus" | "pro" | "business" | "team" | "enterprise" | "edu"
        )
    })
}

pub fn inspect(call: &Call, home: Option<&Path>) -> Value {
    let result = snapshot(&call.node, home);
    let (login, availability) = match &result {
        Ok(_) => ("authenticated", "ready"),
        Err("auth_expired") => ("signed_out", "auth_expired"),
        Err(reason) => ("unknown", *reason),
    };
    let mut info = account("codex", &call.instance, "daemon", login, "native", vec![]);
    if home.is_some() {
        info["account_id"] = call.input["account_id"].clone();
    }
    info["quota"] = json!({"status":availability});
    if let Ok(v) = result {
        info["quota"]["pool_ref"] = json!(v.pool);
        if let Some(plan) = plan(&v.account) {
            info["quota"]["plan"] = json!(plan);
        }
    }
    info
}

fn measure(
    before: &mut Snapshot,
    node: &str,
    home: Option<&Path>,
    expected: Option<&Value>,
) -> Result<Vec<Metric>, &'static str> {
    if expected.is_some_and(|value| value.as_str() != before.pool.as_deref()) {
        return Err("binding_changed");
    }
    let data = before
        .client
        .request("account/rateLimits/read", Value::Null)
        .map_err(status)?;
    let after = read(&mut before.client)?;
    if after != before.account || identity(node, &after, home).as_ref().ok() != Some(&before.pool) {
        return Err("binding_changed");
    }
    let metrics = parse(&data).map_err(|_| "invalid_response")?;
    if metrics.is_empty() {
        return Err("unavailable");
    }
    Ok(metrics)
}

pub fn query(call: &Call, home: Option<&Path>) -> Result<Value> {
    let scope = if home.is_some() { "managed" } else { "current" };
    ensure!(
        call.phase == Phase::Apply
            && call.instance == "default"
            && call.input["scope"] == scope
            && (home.is_none() || call.input["pool_ref"].is_string()),
        "invalid subscription target"
    );
    let measured = snapshot(&call.node, home).and_then(|mut before| {
        measure(&mut before, &call.node, home, Some(&call.input["pool_ref"]))
    });
    Ok(match measured {
        Ok(metrics) => json!({"status":"ok","metrics":metrics}),
        Err(reason) => json!({"status":reason,"metrics":[]}),
    })
}

pub fn collect(call: &Call) -> Result<Value> {
    // Never look up a second account to label a previous reading. The same
    // connection supplies the original binding, metrics and final check.
    let measured = match snapshot(&call.node, None) {
        Ok(mut before) => {
            let result = measure(&mut before, &call.node, None, None);
            if let Some(pool) = &before.pool
                && call.instance == "default"
                && !call.node.is_empty()
            {
                return current_observation(
                    &call.node,
                    "codex",
                    pool,
                    plan(&before.account),
                    result,
                );
            }
            result
        }
        Err(reason) => Err(reason),
    };
    match measured {
        Ok(metrics) => observation("codex", "native", "ok", metrics),
        Err("unsupported" | "auth_expired") => {
            observation("codex", "unknown", "unsupported", vec![])
        }
        Err(_) => observation("codex", "unknown", "unavailable", vec![]),
    }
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
