//! Project fixed scalar columns from the bundled readers. In particular,
//! telemetry.retry includes the entire original record in its inner preview.
//! Its private payload and opaque event ID stay in the target's plan.
use super::*;
use agentdrome_metrics::text;

pub(super) fn hex(value: &Value, len: usize) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() == len
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub(super) fn scalars(row: &Value, fields: &[&str]) -> Value {
    let mut output = json!({});
    for &key in fields {
        let v = &row[key];
        if v.is_u64() || v.is_boolean() || v.as_str().is_some_and(|s| text(s).is_ok()) {
            output[key] = v.clone();
        }
    }
    output
}

fn page(
    data: &Value,
    key: &str,
    mut project: impl FnMut(&Value) -> Outcome<Value>,
) -> Outcome<Value> {
    let rows = data[key].as_array().ok_or_else(unavailable)?;
    let items = rows.iter().map(&mut project).collect::<Outcome<Vec<_>>>()?;
    let more = data["has_more"].as_bool().ok_or_else(unavailable)?;
    if more && items.is_empty() {
        return Err(unavailable());
    }
    Ok(json!({"items":items,"has_more":more}))
}

pub(super) fn archives(data: &Value) -> Outcome<Value> {
    page(data, "items", |row| {
        if !row["name"].as_str().is_some_and(valid_name)
            || !row["bytes"].is_u64()
            || !row["modified_at"].is_u64()
        {
            return Err(unavailable());
        }
        Ok(scalars(row, &["name", "bytes", "modified_at"]))
    })
}

const NUMBERS: &[&str] = &[
    "requests",
    "input",
    "output",
    "cache_read",
    "cache_write",
    "unknown_requests",
    "unknown_token_requests",
];
const USD: &[&str] = &["estimated_usd", "recorded_usd", "cost_usd"];

// Single charges fit Decimal, but the ledger adds them as i128 at 10^-18
// USD. A sum can therefore need more significant digits than Decimal holds.
fn units(value: &Value) -> Outcome<i128> {
    let s = value.as_str().ok_or_else(unavailable)?;
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || whole.len() > 21
        || whole.len() > 1 && whole.starts_with('0')
        || s.ends_with('.')
        || fraction.len() > 18
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(unavailable());
    }
    format!("{whole}{fraction:0<18}")
        .parse()
        .map_err(|_| unavailable())
}

pub(super) fn totals(data: &Value) -> Outcome<Value> {
    if NUMBERS
        .iter()
        .any(|&k| !data[k].as_u64().is_some_and(|n| n < (1 << 53)))
        || data["unknown_requests"].as_u64() > data["requests"].as_u64()
        || data["unknown_token_requests"].as_u64() > data["unknown_requests"].as_u64()
        || units(&data["estimated_usd"])?.checked_add(units(&data["recorded_usd"])?)
            != Some(units(&data["cost_usd"])?)
    {
        return Err(unavailable());
    }
    let mut total = scalars(data, NUMBERS);
    for &key in USD {
        total[key] = data[key].clone();
    }
    Ok(total)
}

fn matching(row: &Value, app: &str, source: Option<&str>) -> Outcome<()> {
    if row["app"] != app
        || !row["node"].as_str().is_some_and(|s| text(s).is_ok())
        || source.is_some_and(|id| row["node"] != id)
    {
        return Err(unavailable());
    }
    Ok(())
}

fn evidence(row: &Value, app: &str, source: Option<&str>) -> Outcome<Value> {
    matching(row, app, source)?;
    Ok(scalars(
        row,
        &[
            "node",
            "app",
            "at",
            "end",
            "source",
            "model",
            "rank",
            "id",
            "requests",
            "input",
            "output",
            "cache_read",
            "cache_write",
            "cost_kind",
            "cost_usd",
            "tokens_known",
        ],
    ))
}

pub(super) fn sources(
    data: &Value,
    app: &str,
    source: Option<&str>,
    exclusions: bool,
) -> Outcome<Value> {
    let mut result = page(data, "items", |row| {
        if exclusions {
            let excluded = evidence(&row["excluded"], app, source)?;
            let witness = if row["witness"].is_null() {
                None
            } else {
                Some(evidence(&row["witness"], app, excluded["node"].as_str())?)
            };
            let reason = row["reason"]
                .as_str()
                .filter(|s| {
                    matches!(
                        *s,
                        "higher_priority_overlap" | "covered_by_day" | "proxy_match_600s"
                    )
                })
                .unwrap_or("unexplained");
            return Ok(json!({"reason":reason,"excluded":excluded,"witness":witness}));
        }
        matching(row, app, source)?;
        Ok(scalars(
            row,
            &[
                "node",
                "app",
                "channel",
                "source",
                "rank",
                "first_at",
                "last_at",
                "raw_rows",
                "detail_rows",
                "daily_rows",
                "observations",
                "visible_rows",
                "excluded_rows",
                "request_unit",
            ],
        ))
    })?;
    if !hex(&data["stamp"], 32) {
        return Err(unavailable());
    }
    result["stamp"] = data["stamp"].clone();
    Ok(result)
}

pub(super) fn lane(value: &Value) -> Outcome<&str> {
    let name = value.as_str().ok_or_else(unavailable)?;
    if matches!(name, "usage" | "quota" | "gateway")
        || name
            .strip_prefix("quota:")
            .is_some_and(|s| hex(&json!(s), 64))
    {
        return Ok(name);
    }
    Err(unavailable())
}

pub(super) fn conflicts(data: &Value) -> Outcome<Value> {
    page(data, "conflicts", |row| {
        lane(&row["lane"])?;
        if !row["id"]
            .as_u64()
            .is_some_and(|id| (1..1 << 53).contains(&id))
            || !row["position"].is_u64()
            || !row["at"].is_u64()
        {
            return Err(unavailable());
        }
        Ok(scalars(
            row,
            &["id", "lane", "at", "position", "revision", "observed_at"],
        ))
    })
}

pub(super) fn delivery(data: &Value) -> Outcome<Value> {
    let mut result = page(&data["diagnostics"], "items", |row| {
        lane(&row["lane"])?;
        let mut public = scalars(
            row,
            &[
                "node",
                "lane",
                "pending",
                "first_pending_at",
                "last_success",
                "checked",
                "paused",
                "unbound",
                "staged",
                "staged_records",
                "first_staged_at",
                "staged_replay",
                "delivery_checked",
                "quarantined",
                "first_conflict_at",
                "retry_at",
                "disputed",
                "incompatible",
            ],
        );
        for key in ["last_error", "delivery_error"] {
            if let Some(code) = row[key].as_str() {
                public[key] = json!(match code {
                    "upgrade_hub"
                    | "staged_ingest_conflict"
                    | "quota_ingest_failed"
                    | "quota_ingest_conflict"
                    | "usage_ingest_conflict"
                    | "usage_compare_failed"
                    | "usage_collect_or_price_failed"
                    | "usage_ingest_failed"
                    | "hub_binding_changed"
                    | "quota_unavailable"
                    | "binding_review_required"
                    | "hub_conflict" => code,
                    _ => "failed",
                });
            }
        }
        Ok(public)
    })?;
    result["queue"] = scalars(
        data,
        &["pending", "paused", "staged", "quarantined", "last_success"],
    );
    result["usage"] = scalars(
        &data["usage"],
        &[
            "last_success",
            "has_more",
            "remaining",
            "deferred",
            "managed_profiles",
            "scanning",
            "interrupted",
            "rescan_required",
        ],
    );
    Ok(result)
}
