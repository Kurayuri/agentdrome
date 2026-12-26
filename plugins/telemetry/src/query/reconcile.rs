//! Cross-channel evidence is a shared upstream response ID on the same node
//! and application. Never infer a pair from time, price, token counts or names.
use super::Filter;
use crate::ledger::{Entry, Metric};
use agentdrome_metrics::Usage;
use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const CANDIDATES:&str = "
WITH channels AS (
    SELECT node,app,id,at,until,body,0 AS gateway FROM reported WHERE origin<>'gateway' AND kind='usage'
    UNION ALL
    SELECT node,app,id,at,until,body,1 AS gateway FROM entries WHERE origin='gateway' AND kind='usage'
), scoped AS (
    SELECT node,app,id,at,gateway,
           CASE WHEN until IS NULL THEN 1 ELSE json_extract(body,'$.metric.usage.requests') END AS requests,
           CASE WHEN until IS NULL THEN json_extract(body,'$.metric.usage.metadata_v2.request_id') END AS ref
    FROM channels
    WHERE (?1 IS NULL OR node=?1) AND (?2 IS NULL OR app=?2)
    AND at>=?3 AND at<?4 AND (until IS NULL OR until<=?4)
), keys AS (
    SELECT node,app,id,at,gateway,requests,
        CASE WHEN length(ref)=73 AND substr(ref,1,9)='response:'
            AND substr(ref,10) NOT GLOB '*[^0-9a-f]*' THEN ref END AS request_id
    FROM scoped
)
SELECT node,app,request_id,
       SUM(CASE WHEN gateway=0 THEN requests ELSE 0 END),
       SUM(CASE WHEN gateway=1 THEN requests ELSE 0 END),
       MIN(id) FILTER (WHERE gateway=0),MIN(id) FILTER (WHERE gateway=1)
FROM keys GROUP BY node,app,request_id
ORDER BY MAX(at) DESC,node,app,request_id";

fn read(db: &Connection, node: &str, app: &str, id: &str) -> Result<Box<Usage>> {
    let body: String = db
        .prepare_cached(
            "SELECT body FROM entries WHERE node=?1 AND app=?2 AND kind='usage' AND id=?3",
        )?
        .query_row((node, app, id), |row| row.get(0))?;
    match serde_json::from_str::<Entry>(&body)?.metric {
        Metric::Usage(u) => Ok(u),
        _ => bail!("invalid usage pair"),
    }
}

fn measurement(u: &Usage) -> Value {
    let counts = u
        .tokens_known()
        .then_some([u.input, u.output, u.cache_read, u.cache_write]);
    json!({"id":crate::ledger::public_id(&u.id),"at":u.at,"model":u.model,"tier":u.tier,"provider":u.provider,
           "tokens":counts,"cost_kind":u.cost_kind,"cost_usd":u.cost_usd})
}

pub fn reconcile(db: &Connection, filter: &Filter) -> Result<Value> {
    let limit = filter.page_size()?;
    let (from, to) = filter.bounds()?;
    let mut stmt = db.prepare(CANDIDATES)?;
    let mut rows = stmt.query(params![filter.node, filter.app, from, to])?;
    let mut pairs = vec![];
    let mut counts = BTreeMap::from([
        ("no_session_id", 0u64),
        ("no_gateway_id", 0),
        ("sessions_only", 0),
        ("gateway_only", 0),
        ("ambiguous", 0),
        ("linked", 0),
    ]);
    let mut index = 0;
    while let Some(row) = rows.next()? {
        let sessions: u64 = row.get(3)?;
        let gateway: u64 = row.get(4)?;
        let Some(request_id) = row.get::<_, Option<String>>(2)? else {
            *counts.get_mut("no_session_id").unwrap() += sessions;
            *counts.get_mut("no_gateway_id").unwrap() += gateway;
            continue;
        };
        let group = match (sessions, gateway) {
            (1, 1) => "linked",
            (0, 1) => "gateway_only",
            (1, 0) => "sessions_only",
            _ => "ambiguous",
        };
        *counts.get_mut(group).unwrap() += 1;
        if sessions == 0 || gateway == 0 {
            continue;
        }
        index += 1;
        if index <= filter.offset || pairs.len() >= limit {
            continue;
        }
        let node: String = row.get(0)?;
        let app: String = row.get(1)?;
        let mut pair = json!({"node":node,"app":app,"request_id":request_id,
            "sessions_count":sessions,"gateway_count":gateway,"status":group});
        if group == "linked" {
            let left = read(db, &node, &app, &row.get::<_, String>(5)?)?;
            let right = read(db, &node, &app, &row.get::<_, String>(6)?)?;
            pair["sessions"] = measurement(&left);
            pair["gateway"] = measurement(&right);
            pair["status"] = json!(if !left.tokens_known() || !right.tokens_known() {
                "unmeasured"
            } else if pair["sessions"]["tokens"] == pair["gateway"]["tokens"] {
                "matched"
            } else {
                "different"
            });
        }
        pairs.push(pair);
    }
    Ok(json!({"counts":counts,"pairs":pairs,"has_more":index>filter.offset.saturating_add(limit)}))
}
