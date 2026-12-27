//! Only project public binding evidence, measurement fields and known status
//! codes. Local paths, queue cursors, login material and plugin diagnostics
//! cannot pass through by adding a field to a plugin's response.
use super::*;
use agentdrome_metrics::{Metric, Observation, TargetRef, text};
use std::collections::HashSet;
use uuid::Uuid;

pub(super) fn status(value: &Value) -> &str {
    match value.as_str() {
        Some(
            s @ ("ok" | "partial" | "failed" | "ready" | "unavailable" | "unsupported"
            | "rate_limited" | "timeout" | "auth_expired" | "invalid_response"
            | "binding_changed" | "binding_missing" | "hub_only" | "unverified"
            | "upstream_error" | "backoff" | "replayed" | "staged" | "conflict" | "deferred"),
        ) => s,
        _ => "unknown",
    }
}

fn label(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| text(s).is_ok())
}

pub(super) fn valid_key(id: &str, revision: &str) -> bool {
    (id == "native:current"
        || id.split_once(':').is_some_and(|(prefix, key)| {
            matches!(prefix, "account" | "provider")
                && Uuid::parse_str(key).is_ok_and(|id| id.to_string() == key)
        }))
        && revision.len() == 64
        && revision
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub(super) fn reference(row: &Value) -> Outcome<TargetRef> {
    let target: TargetRef = serde_json::from_value(json!({
        "id":row["id"],"revision":row["revision"],"account_ref":row["account_ref"],
        "provider_ref":row["provider_ref"], "pool_ref":row["pool_ref"], "plan":row["plan"]
    }))
    .map_err(|_| unavailable())?;
    target.validate().map_err(|_| unavailable())?;
    Ok(target)
}

pub(super) fn entry(row: &Value, node: &str, app: &str) -> Outcome<Value> {
    let target = reference(row)?;
    // Catalog-issued selections use the host's canonical IDs. Imported
    // historical bindings can legitimately use other opaque references.
    if !valid_key(&target.id, &target.revision) {
        return Err(unavailable());
    }
    let capability = match row["kind"].as_str() {
        Some("native") => "quota.native",
        Some("balance") => "quota.balance",
        _ => return Err(unavailable()),
    };
    let state = status(&row["status"]);
    if row["node"] != node
        || row["app"] != app
        || row["capability"] != capability
        || row["available"] != (state == "ready")
        || state == "unknown"
    {
        return Err(unavailable());
    }
    let mut item = json!(target);
    item["node"] = json!(node);
    item["app"] = json!(app);
    item["kind"] = row["kind"].clone();
    item["capability"] = json!(capability);
    item["available"] = row["available"].clone();
    item["status"] = json!(state);
    for (key, allowed) in [
        ("custody", ["local", "hub", "native"]),
        (
            "login_status",
            ["authenticated", "signed_out", "unavailable"],
        ),
    ] {
        item[key] = json!(
            row[key]
                .as_str()
                .filter(|s| allowed.contains(s))
                .unwrap_or("unknown")
        );
    }
    for key in ["provider_name", "account_name"] {
        if let Some(name) = label(&row[key]) {
            item[key] = json!(name);
        }
    }
    Ok(item)
}

pub(super) fn directory(value: &Value, node: &str, app: &str) -> Outcome<Vec<Value>> {
    let rows = value["targets"].as_array().ok_or_else(unavailable)?;
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| {
            let item = entry(row, node, app)?;
            if !seen.insert(row["id"].as_str().ok_or_else(unavailable)?) {
                return Err(unavailable());
            }
            Ok(item)
        })
        .collect()
}

fn scalars(row: &Value, keys: &[&str]) -> Value {
    let mut data = json!({});
    for &key in keys {
        if row[key].is_u64() || row[key].is_boolean() {
            data[key] = row[key].clone();
        }
    }
    data
}

pub(super) fn health(value: &Value) -> Value {
    let mut out = scalars(
        value,
        &["pending", "paused", "staged", "quarantined", "last_success"],
    );
    let usage = &value["usage"];
    out["usage"] = scalars(
        usage,
        &[
            "last_success",
            "has_more",
            "remaining",
            "deferred",
            "scanning",
            "managed_profiles",
            "interrupted",
            "rescan_required",
        ],
    );
    out["usage"]["failed"] = json!(usage["last_error"].is_string());
    out["usage"]["review_required"] = json!(usage["last_error"] == "binding_review_required");
    out
}

fn item(row: &Value, scope: &Value, history: bool) -> Outcome<Value> {
    if row["node"] != scope["node"] || row["app"] != scope["app"] {
        return Err(unavailable());
    }
    let at = row["at"].as_u64().ok_or_else(unavailable)?;
    let status = status(&row["status"]);
    let metrics: Vec<Metric> =
        serde_json::from_value(row["metrics"].clone()).map_err(|_| unavailable())?;
    if metrics.len() > 128 {
        return Err(unavailable());
    }
    let mut item = json!({"node":scope["node"],"app":scope["app"],"at":at,
        "provider":label(&row["provider"]).ok_or_else(unavailable)?,"status":status,
        "metrics":metrics});
    if !row["target_v2"].is_null() {
        item["target_v2"] = json!(reference(&row["target_v2"])?);
    } else if !history {
        return Err(unavailable());
    }
    // The latest failure may have an older successful reading for exactly
    // this binding. A missing reading is unknown and must never become zero.
    if !history {
        if let Some(success) = row["last_success_at"].as_u64() {
            if success > at || metrics.is_empty() {
                return Err(unavailable());
            }
            item["last_success_at"] = json!(success);
        } else if !metrics.is_empty() {
            return Err(unavailable());
        }
    }
    Ok(item)
}

pub(super) fn page(value: &Value, scope: &Value, history: bool) -> Outcome<Value> {
    let rows = value[if history { "observations" } else { "items" }]
        .as_array()
        .ok_or_else(unavailable)?;
    let items = rows
        .iter()
        .map(|row| item(row, scope, history))
        .collect::<Outcome<Vec<_>>>()?;
    Ok(
        json!({"app":scope["app"], "source":scope["node"], "items":items,
        "has_more":value["has_more"].as_bool().ok_or_else(unavailable)?,
        "offset":scope["offset"], "total":value["total"].as_u64()}),
    )
}

pub(super) fn measurement(value: Value, app: &str, expected: &Value) -> Outcome<Value> {
    let sample: Observation = serde_json::from_value(value).map_err(|_| uncertain())?;
    let target = reference(expected).map_err(|_| uncertain())?;
    sample.validate().map_err(|_| uncertain())?;
    if sample.app != app || sample.target.as_ref() != Some(&target) {
        return Err(uncertain());
    }
    Ok(json!({"app":sample.app,"at":sample.at,"target_v2":target,
        "provider":sample.provider, "status":status(&json!(sample.status)),
        "metrics":sample.metrics,"recorded":false}))
}

pub(super) fn sync(value: &Value, app: &str, lane: &str) -> Outcome<Value> {
    let row = &value[lane];
    if value["app"] != app || !matches!(status(&row["status"]), "ok" | "partial" | "failed") {
        return Err(uncertain());
    }
    let counts = scalars(
        row,
        &[
            "batches",
            "conflicts",
            "records",
            "observations",
            "remaining",
            "has_more",
            "deferred",
            "quarantined",
        ],
    );
    Ok(
        json!({"app":app,"lane":lane,"status":status(&value["status"]),
        "counts":counts,"pending":value["pending"].as_u64()}),
    )
}

pub(super) fn batch(value: &Value, app: &str, approved: &Value) -> Outcome<Value> {
    let rows = value["results"].as_array().ok_or_else(uncertain)?;
    let targets = approved["targets"].as_array().ok_or_else(uncertain)?;
    if value["app"] != app || rows.len() != targets.len() {
        return Err(uncertain());
    }
    let mut items = Vec::new();
    for (row, target) in rows.iter().zip(targets) {
        if row["id"] != target["id"] || row["revision"] != target["revision"] {
            return Err(uncertain());
        }
        items.push(json!({"id":target["id"],"revision":target["revision"],
            "status":status(&row["status"]),"recorded":row["recorded"]==true,
            "retry_at":row["retry_at"].as_u64()}));
    }
    Ok(json!({"app":app,"status":status(&value["status"]),
        "results":items,"pending":value["pending"].as_u64()}))
}
