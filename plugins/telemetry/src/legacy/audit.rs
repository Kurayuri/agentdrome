//! Derive explanations from the current canonical ledger. No second history or
//! import log is required to restore these diagnostics from an exported ledger.
use crate::ledger::{self, Entry, Metric};
use agentdrome_plugin_sdk::{Capability, Effect, Visibility};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn exclusions_capability() -> Capability {
    Capability::new("telemetry.exclusions", "核对未计入报表的旧账", Effect::Read)
        .resource("ledger")
        .visibility(Visibility::Local)
        .description("查看保存在账本中但未计入会话报表的记录、覆盖依据与时间范围。网关独立统计。")
        .input(
            json!({"type":"object","additionalProperties":false,"properties":{
            "node":{"type":"string"},"app":{"type":"string"},
            "from":{"type":"integer","minimum":0},"to":{"type":"integer","minimum":1},
            "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
            "offset":{"type":"integer","minimum":0,"default":0}}}),
        )
        .output(json!({"type":"object","required":["items","has_more","next_offset","stamp"]}))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Filter {
    node: Option<String>,
    app: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    offset: usize,
    limit: Option<usize>,
}

// Include enough metering fields to compare decisions, but no bodies,
// extension payloads or unbounded arrays of quota windows.
pub(super) fn evidence(entry: &Entry) -> Value {
    let (node, kind, app, id) = entry.key();
    let mut row = match &entry.metric {
        Metric::Usage(u) => json!({
            "at":u.at,"end":u.end,"provider":u.provider,"model":u.model,"source":u.source,
            "requests":u.requests,"input":u.input,"output":u.output,"cache_read":u.cache_read,
            "cache_write":u.cache_write,"cost_kind":u.cost_kind,"cost_usd":u.cost_usd,
            "status_code":u.status_code,"tier":u.tier,"tier_source":u.tier_source,"tokens_known":u.tokens_known(),
            "request_model":u.request_model,"pricing_model":u.pricing_model,"effort":u.effort,
            "latency_ms":u.latency_ms,"first_token_ms":u.first_token_ms,
            "avg_latency_ms":u.avg_latency_ms,"success_count":u.success_count
        }),
        Metric::Retired(m) => json!({"day":m.day,"retired":true}),
        Metric::Quota(q) => json!({"at":q.at,"provider":q.provider,"status":q.status,
            "windows":q.metrics.len(),"sample":q.metrics.first()}),
    };
    row["node"] = json!(node);
    row["kind"] = json!(kind);
    row["app"] = json!(app);
    row["id"] = json!(ledger::public_id(id));
    row["rank"] = json!(entry.rank);
    row
}

fn explain(db: &Connection, entry: Entry) -> Result<Value> {
    let Metric::Usage(u) = &entry.metric else {
        anyhow::bail!("unexpected non-usage exclusion")
    };
    // Membership is determined by reported, not by these lookups. Choose
    // one stable witness even when several rows cover the same interval.
    let (reason, witness) = if let Some(end) = u.end {
        let row = db
            .prepare_cached(
                "SELECT body FROM entries
             WHERE node=?1 AND app=?2 AND kind='usage' AND rank>?3 AND rank<4 AND at<?5
               AND (at>=?4 OR until>?4)
             ORDER BY rank DESC, at, id LIMIT 1",
            )?
            .query_row(params![entry.node, u.app, entry.rank, u.at, end], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        ("higher_priority_overlap", row)
    } else {
        let day = db
            .prepare_cached(
                "SELECT body FROM active_days WHERE node=?1 AND app=?2 AND at<=?3 AND until>?3
             ORDER BY rank DESC, at, id LIMIT 1",
            )?
            .query_row(params![entry.node, u.app, u.at], |r| r.get::<_, String>(0))
            .optional()?;
        if day.is_some() {
            ("covered_by_day", day)
        } else {
            let row = db
                .prepare_cached(
                    "SELECT p.body FROM entries p JOIN entries e
                   ON p.node=e.node AND p.app=e.app AND p.signature=e.signature AND p.model=e.model
                 WHERE e.node=?1 AND e.kind='usage' AND e.app=?2 AND e.id=?3 AND e.origin='session'
                   AND p.origin='proxy' AND p.at BETWEEN e.at-600 AND e.at+600
                 ORDER BY abs(p.at-e.at), p.rank DESC, p.id LIMIT 1",
                )?
                .query_row(params![entry.node, u.app, u.id], |r| r.get::<_, String>(0))
                .optional()?;
            ("proxy_match_600s", row)
        }
    };
    let witness = witness
        .map(|s| serde_json::from_str::<Entry>(&s))
        .transpose()?;
    let reason = if witness.is_some() {
        reason
    } else {
        "unexplained"
    };
    Ok(
        json!({"reason":reason,"excluded":evidence(&entry),"witness":witness.as_ref().map(evidence)}),
    )
}

pub fn exclusions(db: &Connection, input: Value) -> Result<Value> {
    let filter: Filter = serde_json::from_value(input)?;
    let from = filter.from.unwrap_or(0);
    let to = filter.to.unwrap_or(i64::MAX);
    let limit = filter.limit.unwrap_or(25);
    ensure!(from >= 0 && to > from, "invalid time window");
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let mut query = db.prepare(
        "SELECT e.body FROM entries e
         WHERE e.kind='usage' AND e.origin<>'gateway'
           AND (?1 IS NULL OR e.node=?1) AND (?2 IS NULL OR e.app=?2)
           AND e.at>=?3 AND e.at<?4 AND (e.until IS NULL OR e.until<=?4)
           AND NOT EXISTS (
              SELECT 1 FROM reported r
              WHERE r.node=e.node AND r.kind=e.kind AND r.app=e.app AND r.id=e.id
           )
         ORDER BY e.at DESC, e.node, e.app, e.id LIMIT ?5 OFFSET ?6",
    )?;
    let mut rows = query.query(params![
        filter.node,
        filter.app,
        from,
        to,
        limit + 1,
        filter.offset
    ])?;
    let mut items = Vec::new();
    let mut more = false;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            more = true;
            break;
        }
        items.push(explain(
            db,
            serde_json::from_str(&row.get::<_, String>(0)?)?,
        )?);
    }
    let next = filter.offset.checked_add(items.len());
    Ok(
        json!({"items":items,"has_more":more,"next_offset":more.then_some(next),"stamp":ledger::stamp(db)?}),
    )
}
