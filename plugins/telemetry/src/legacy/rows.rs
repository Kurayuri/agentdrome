use super::{Snapshot, columns};
use crate::ledger::{Entry, Metric};
use agentdrome_metrics::{CostKind, Metric as Window, Observation, Usage};
use anyhow::{Context, Result, ensure};
use chrono::{FixedOffset, Local, NaiveDate, TimeZone};
use rusqlite::{Row, types::ValueRef};
use sha2::{Digest, Sha256};

pub(super) struct Imported {
    pub entry: Entry,
    pub source_node: Option<String>,
    pub boundary: Option<&'static str>,
}

fn interval(row: &Row<'_>, date: &str, offset: Option<i32>) -> Result<(i64, i64, &'static str)> {
    if let (Some(start), Some(end)) = (
        row.get::<_, Option<i64>>("day_start_utc")?,
        row.get::<_, Option<i64>>("day_end_utc")?,
    ) && end > start
    {
        return Ok((start, end, "source_utc"));
    }
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
    let midnight = |date: NaiveDate| -> Result<i64> {
        let timestamp = date
            .and_hms_opt(0, 0, 0)
            .context("invalid local midnight")?;
        match offset {
            Some(minutes) => Ok(FixedOffset::east_opt(minutes * 60)
                .context("invalid timezone")?
                .from_local_datetime(&timestamp)
                .single()
                .context("invalid calendar day")?
                .timestamp()),
            None => Ok(Local
                .from_local_datetime(&timestamp)
                .earliest()
                .context("missing local midnight, specify utc_offset_minutes")?
                .timestamp()),
        }
    };
    Ok((
        midnight(day)?,
        midnight(day.succ_opt().context("invalid rollup date")?)?,
        if offset.is_some() {
            "fixed_offset"
        } else {
            "local_zone"
        },
    ))
}

fn optional(row: &Row<'_>, name: &str) -> Result<Option<String>> {
    Ok(row
        .get::<_, Option<String>>(name)?
        .filter(|s| !s.trim().is_empty()))
}

// SQLite CAST(REAL AS TEXT) can drop significant digits and emit exponents.
// Use the shortest round-trip decimal of the stored REAL. Keep ordinary TEXT
// spellings byte-for-byte so importing an existing snapshot stays idempotent.
fn amount(row: &Row<'_>, name: &str) -> Result<Option<String>> {
    let value = match row.get_ref(name)? {
        ValueRef::Null => return Ok(None),
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(n) => serde_json::Number::from_f64(n)
            .context("non-finite legacy amount")?
            .to_string(),
        ValueRef::Text(bytes) => {
            let raw = std::str::from_utf8(bytes)?;
            if raw.trim().is_empty() {
                return Ok(None);
            }
            raw.to_owned()
        }
        ValueRef::Blob(_) => anyhow::bail!("invalid legacy amount type"),
    };
    let Some((base, exponent)) = value.split_once(['e', 'E']) else {
        return Ok(Some(value));
    };
    // Expand scientific notation without a float conversion. Bound the
    // decimal point before padding, even for exponents like 1e2147483647.
    let base = base.strip_prefix('+').unwrap_or(base);
    let (whole, fraction) = base.split_once('.').unwrap_or((base, ""));
    let digits = format!("{whole}{fraction}");
    ensure!(
        !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()),
        "invalid legacy decimal"
    );
    let power = exponent.parse::<i32>()?;
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Ok(Some("0".to_owned()));
    }
    let point = whole.len() as i64 + i64::from(power) - (digits.len() - trimmed.len()) as i64;
    let significant = trimmed.trim_end_matches('0');
    ensure!(
        point <= 29 && significant.len() as i64 - point <= 18,
        "legacy decimal out of range"
    );
    let plain = if point <= 0 {
        format!("0.{}{significant}", "0".repeat((-point) as usize))
    } else if point as usize >= significant.len() {
        format!(
            "{significant}{}",
            "0".repeat(point as usize - significant.len())
        )
    } else {
        let (left, right) = significant.split_at(point as usize);
        format!("{left}.{right}")
    };
    Ok(Some(plain))
}

fn fresh(app: &str, semantics: i64, input: u64, read: u64, write: u64) -> Result<u64> {
    ensure!(
        (0..=2).contains(&semantics),
        "unsupported input token semantics"
    );
    if matches!(app, "codex" | "gemini" | "grokbuild") && semantics != 2 {
        let included = if semantics == 1 {
            read.saturating_add(write)
        } else {
            read
        };
        Ok(input.checked_sub(included).unwrap_or(input))
    } else {
        Ok(input)
    }
}

pub(super) fn usage(
    source: &Snapshot,
    host: &str,
    table: &str,
    daily: bool,
    mut accept: impl FnMut(Imported) -> Result<()>,
) -> Result<()> {
    // Table names are constants; projections are assembled exclusively from this allowlist.
    // Omit raw provider settings, request contents, errors and session text by construction.
    let found = columns(&source.db, table)?;
    let names = [
        "node_id",
        "request_id",
        "created_at",
        "date",
        "day_start_utc",
        "day_end_utc",
        "request_count",
        "success_count",
        "app_type",
        "provider_id",
        "model",
        "request_model",
        "pricing_model",
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_creation_tokens",
        "input_token_semantics",
        "total_cost_usd",
        "service_tier",
        "service_tier_source",
        "reasoning_effort",
        "data_source",
        "status_code",
        "latency_ms",
        "first_token_ms",
        "avg_latency_ms",
    ];
    let projection = names
        .into_iter()
        .map(|col| {
            if !found.contains(col) {
                format!("NULL AS {col}")
            } else {
                col.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = source
        .db
        .prepare(&format!("SELECT {projection} FROM {table}"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let source_node: Option<String> = if source.rank == 3 {
            row.get("node_id")?
        } else {
            None
        };
        let node = source.node(host, source_node.as_deref())?;
        let app: String = row.get("app_type")?;
        let provider = optional(row, "provider_id")?.unwrap_or_else(|| "unknown".to_owned());
        let model = optional(row, "model")?.unwrap_or_else(|| "unknown".to_owned());
        let request_model = optional(row, "request_model")?;
        let pricing_model = optional(row, "pricing_model")?;
        let (id, at, end, requests, origin, boundary) = if daily {
            let date: String = row.get("date")?;
            let (start, end, boundary) = interval(row, &date, source.source.utc_offset_minutes)?;
            let id = Sha256::digest(serde_json::to_vec(&(
                &date,
                &provider,
                &model,
                &request_model,
                &pricing_model,
            ))?);
            (
                format!("daily:{id:x}"),
                start,
                Some(end),
                row.get("request_count")?,
                "daily_rollup".to_owned(),
                Some(boundary),
            )
        } else {
            (
                row.get("request_id")?,
                row.get("created_at")?,
                None,
                1,
                optional(row, "data_source")?.unwrap_or_else(|| "legacy".to_owned()),
                None,
            )
        };
        ensure!(
            !id.starts_with("gateway:"),
            "legacy request uses the reserved gateway namespace"
        );
        let cache_read = row.get::<_, Option<u64>>("cache_read_tokens")?.unwrap_or(0);
        let cache_write = row
            .get::<_, Option<u64>>("cache_creation_tokens")?
            .unwrap_or(0);
        let semantics = row
            .get::<_, Option<i64>>("input_token_semantics")?
            .unwrap_or(if daily { 2 } else { 0 });
        let input = fresh(
            &app,
            semantics,
            row.get("input_tokens")?,
            cache_read,
            cache_write,
        )?;
        let cost_usd = amount(row, "total_cost_usd")?;
        let cost_kind = if cost_usd.is_some() {
            CostKind::Recorded
        } else {
            CostKind::Unknown
        };
        let metric = Usage {
            id,
            app,
            at,
            end,
            model,
            provider,
            input,
            output: row.get("output_tokens")?,
            cache_read,
            cache_write,
            tier: optional(row, "service_tier")?,
            tier_source: optional(row, "service_tier_source")?,
            effort: optional(row, "reasoning_effort")?,
            source: origin,
            cost_usd,
            cost_kind,
            requests,
            latency_ms: row.get("latency_ms")?,
            first_token_ms: row.get("first_token_ms")?,
            status_code: row.get("status_code")?,
            revision: 0,
            request_model,
            pricing_model,
            avg_latency_ms: amount(row, "avg_latency_ms")?,
            metadata: None,
            quote: None,
            success_count: row.get("success_count")?,
        };
        accept(Imported {
            source_node,
            boundary,
            entry: Entry {
                node,
                rank: source.rank,
                native_history: false,
                metric: Metric::Usage(Box::new(metric)),
            },
        })?;
    }
    Ok(())
}

pub(super) fn quota(
    source: &Snapshot,
    host: &str,
    mut accept: impl FnMut(Imported) -> Result<()>,
) -> Result<()> {
    let central = source.rank == 3;
    for (table, required) in [
        (
            "quota_observations",
            &["observation_id", "app_type", "provider_id", "sampled_at"][..],
        ),
        (
            "quota_metrics",
            &[
                "observation_id",
                "metric_key",
                "metric_label",
                "utilization_percent",
                "used",
                "remaining",
                "total",
                "unit",
                "resets_at",
            ][..],
        ),
    ] {
        let actual = columns(&source.db, table)?;
        ensure!(
            required.iter().all(|name| actual.contains(*name))
                && actual.contains("node_id") == central,
            "missing or incompatible quota columns in {table}"
        );
    }
    let node = if central { "node_id" } else { "NULL" };
    let scope = if central {
        "AND node_id=?2"
    } else {
        "AND ?2 IS NULL"
    };
    let mut query = source.db.prepare(&format!(
        "SELECT observation_id,app_type,provider_id,sampled_at,{node} FROM quota_observations"
    ))?;
    let mut metrics=source.db.prepare(&format!("SELECT metric_key,metric_label,utilization_percent,
        used,remaining,total,unit,resets_at FROM quota_metrics WHERE observation_id=?1 {scope} ORDER BY metric_key"))?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let original: Option<String> = row.get(4)?;
        let windows = metrics
            .query_map((&id, &original), |m| {
                Ok(Window {
                    key: m.get(0)?,
                    label: m.get(1)?,
                    percent: m.get(2)?,
                    used: m.get(3)?,
                    remaining: m.get(4)?,
                    total: m.get(5)?,
                    unit: m.get(6)?,
                    reset_at: m.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(!windows.is_empty(), "incomplete quota observation");
        let sample = Observation {
            target: None,
            id,
            app: row.get(1)?,
            provider: row.get(2)?,
            at: row.get(3)?,
            status: "ok".to_owned(),
            metrics: windows,
        };
        accept(Imported {
            entry: Entry {
                node: source.node(host, original.as_deref())?,
                rank: source.rank,
                native_history: false,
                metric: Metric::Quota(Box::new(sample)),
            },
            source_node: original,
            boundary: None,
        })?;
    }
    Ok(())
}
