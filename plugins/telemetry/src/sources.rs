//! Count persisted observations independently of the delivery queues. An
//! excluded row is still stored and can have a witness in telemetry.exclusions.
//! One daily aggregate is one stored row, regardless of its request count.
use crate::ledger;
use agentdrome_metrics::text;
use agentdrome_plugin_sdk::{Capability, Effect, Visibility};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn capability() -> Capability {
    Capability::new("telemetry.sources", "本机账本来源", Effect::Read)
        .resource("ledger")
        .visibility(Visibility::Local)
        .description("按来源节点、应用、渠道和来源统计已保存及报表可见行数。仅包含完整落入时间范围的日汇总。")
        .input(json!({"type":"object","additionalProperties":false,"properties":{
            "node":{"type":"string"},"app":{"type":"string"},
            "from":{"type":"integer","minimum":0},"to":{"type":"integer","minimum":1},
            "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
            "offset":{"type":"integer","minimum":0,"default":0}}}))
        .output(json!({"type":"object","required":["items","has_more","next_offset","stamp"]}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    node: Option<String>,
    app: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

// Match query::filter and legacy::exclusions. In particular, imported rows
// named "gateway" are not native gateway measurements. Test membership in the
// unfiltered reporting view so covering rows outside the window still count.
const QUERY: &str = "
    WITH filtered AS (
        SELECT e.node,e.app,e.rank,e.kind,e.at,e.until,
               CASE WHEN e.kind='quota' THEN 'quota'
                    WHEN e.origin='gateway' THEN 'gateway' ELSE 'sessions' END AS channel,
               CASE WHEN e.kind='quota' THEN e.provider
                    ELSE json_extract(e.body,'$.metric.usage.source') END AS source,
               CASE WHEN e.kind='quota' OR e.origin='gateway' THEN 1 ELSE EXISTS (
                   SELECT 1 FROM reported r WHERE r.node=e.node AND r.app=e.app
                      AND r.kind=e.kind AND r.id=e.id
               ) END AS visible
        FROM entries e
        WHERE e.kind<>'retired' AND (?1 IS NULL OR e.node=?1) AND (?2 IS NULL OR e.app=?2)
          AND e.at>=?3 AND e.at<?4 AND (e.until IS NULL OR e.until<=?4)
    )
    SELECT node,app,channel,source,rank,min(at),max(at),count(*),
           sum(kind='usage' AND until IS NULL),sum(until IS NOT NULL),
           sum(kind='quota'),sum(visible)
    FROM filtered
    GROUP BY node,app,channel,source,rank
    ORDER BY node,app,channel,source,rank LIMIT ?5 OFFSET ?6";

pub fn read(db: &Connection, input: Value) -> Result<Value> {
    let filter: Filter = serde_json::from_value(input)?;
    for field in [&filter.node, &filter.app].into_iter().flatten() {
        text(field)?;
    }
    let from = filter.from.unwrap_or(0);
    let to = filter.to.unwrap_or(i64::MAX);
    let limit = filter.limit.unwrap_or(25);
    ensure!(from >= 0 && to > from, "invalid time window");
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let mut statement = db.prepare(QUERY)?;
    let mut items = statement
        .query_map(
            params![filter.node, filter.app, from, to, limit + 1, filter.offset],
            |r| {
                let raw = r.get::<_, u64>(7)?;
                let visible = r.get::<_, u64>(11)?;
                let app: String = r.get(1)?;
                let channel: String = r.get(2)?;
                let source: String = r.get(3)?;
                let mut item = json!({
                    "node":r.get::<_,String>(0)?, "app":app,
                    "channel":channel, "source":source,
                    "rank":r.get::<_,u8>(4)?,
                    "first_at":r.get::<_,i64>(5)?, "last_at":r.get::<_,i64>(6)?,
                    "raw_rows":raw, "detail_rows":r.get::<_,u64>(8)?,
                    "daily_rows":r.get::<_,u64>(9)?, "observations":r.get::<_,u64>(10)?,
                    "visible_rows":visible, "excluded_rows":raw-visible
                });
                if channel == "sessions"
                    && agentdrome_metrics::observed::prompt_model_group(&app, &source)
                {
                    item["request_unit"] = "prompt_model".into();
                    item["proxy_matching"] = "aggregate_only".into();
                }
                Ok(item)
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = items.len() > limit;
    items.truncate(limit);
    Ok(json!({"items":items,"has_more":more,
        "next_offset":more.then(||filter.offset+limit),"stamp":ledger::stamp(db)?}))
}

#[cfg(test)]
mod tests;
