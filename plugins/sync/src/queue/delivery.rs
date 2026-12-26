//! Diagnostics never call collectors, retry work, or write migration state.
//! Keep the historical observation time separate from local commit times.
//! No original batch, cursor, event identifier, or pairing ID leaves this query.
use super::*;

pub fn health_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "diagnostics":{"type":"boolean","default":false,"title":"按来源查看投递诊断"},
        "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
        "offset":{"type":"integer","minimum":0,"default":0}
    }})
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Options {
    diagnostics: bool,
    limit: Option<usize>,
    offset: usize,
}

// An outbox can survive an older writer without a lane row. Never treat
// batches predating recipient binding as eligible for a current or future hub.
const LANES: &str = "
    SELECT lane FROM lanes WHERE node=?1 AND app=?2
    UNION SELECT lane FROM outbox WHERE node=?1 AND app=?2";

impl Queue {
    pub fn report(&self, dir: &Path, call: &Call) -> Result<Value> {
        let opts: Options = serde_json::from_value(call.input.clone())?;
        let limit = opts.limit.unwrap_or(25);
        ensure!((1..=100).contains(&limit), "limit must be 1..100");
        let tx = self.db.unchecked_transaction()?;
        let mut result = self.health()?;
        if opts.diagnostics {
            let mut rows = self.lanes(limit + 1, opts.offset)?;
            if rows.len() <= limit && (call.role == Role::Hub || call.node == call.local_node) {
                // Local lanes precede the sender's inbox in one stable page.
                let skip = if rows.is_empty() && opts.offset > 0 {
                    let total: usize = self.db.query_row(
                        &format!("SELECT count(*) FROM ({LANES})"),
                        (&self.node, &self.app),
                        |r| r.get(0),
                    )?;
                    opts.offset.saturating_sub(total)
                } else {
                    0
                };
                let remaining = limit + 1 - rows.len();
                rows.extend(gateways(dir, call, remaining, skip)?);
            }
            let more = rows.len() > limit;
            rows.truncate(limit);
            result["diagnostics"] = json!({"items":rows,"has_more":more,
                "next_offset":more.then(||opts.offset+limit)});
        }
        tx.commit()?;
        crate::gateway::health(dir, call, &mut result)?;
        Ok(result)
    }

    fn lanes(&self, limit: usize, offset: usize) -> Result<Vec<Value>> {
        let quarantine = self.table("quarantine")?;
        let bound = has_binding(&self.db)?;
        let issues = bound && self.table("delivery_issues")?;
        let outbound = outbox_sql(bound);
        let mut keys = self.db.prepare(&format!(
            "SELECT lane FROM ({LANES}) ORDER BY lane<>'usage',lane LIMIT ?3 OFFSET ?4"
        ))?;
        let mut lanes = keys.query(params![self.node, self.app, limit, offset])?;
        let mut items = Vec::new();
        let now: i64 = self.db.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
        while let Some(row) = lanes.next()? {
            let lane: String = row.get(0)?;
            ensure!(
                matches!(lane.as_str(), "usage" | "quota") || crate::quota::valid_lane(&lane),
                "unsupported delivery lane"
            );
            let key = (&self.node, &self.app, &lane);
            let mut detail=self.db.prepare_cached("
                SELECT last_success,last_error,checked,staged IS NOT NULL,
                       CASE WHEN json_valid(staged) THEN json_extract(staged,'$.count') END,
                       (SELECT min(json_extract(j.value,'$.at')) FROM json_each(
                           CASE WHEN json_valid(staged) THEN staged END,
                           CASE lane WHEN 'usage' THEN '$.batch.records' ELSE '$.batch.observations' END) j)
                FROM lanes WHERE node=?1 AND app=?2 AND lane=?3")?
                .query_row(key,|r|{
                    let error=r.get::<_,Option<String>>(1)?;
                    let staged=r.get::<_,bool>(3)?;
                    Ok(json!({"last_success":r.get::<_,Option<i64>>(0)?, "last_error":error,
                        "checked":r.get::<_,Option<i64>>(2)?, "staged":staged,
                        "staged_records":r.get::<_,Option<usize>>(4)?,
                        "first_staged_at":r.get::<_,Option<i64>>(5)?,
                        "staged_replay":staged && !error.is_some_and(|s|s.ends_with("conflict"))}))
                }).optional()?.unwrap_or_else(||json!({"staged":false,"staged_replay":false}));
            detail["node"] = json!(self.node);
            detail["lane"] = json!(lane);
            detail["retry_at"] = json!(self.backoff(&lane, now)?);
            let (pending, ready, unbound, oldest): (usize, usize, usize, Option<i64>) = self
                .db
                .prepare_cached(&outbound)?
                .query_row(params![self.node, self.app, lane, self.hub_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            detail["pending"] = json!(pending);
            detail["paused"] = json!(pending - ready);
            detail["unbound"] = json!(unbound);
            detail["first_pending_at"] = json!(oldest);
            if issues {
                let incident = self
                    .db
                    .prepare_cached(
                        "
                    SELECT d.code,d.checked FROM delivery_issues d JOIN outbox o
                    ON o.id=d.id AND o.node=d.node AND o.app=d.app AND o.lane=d.lane
                    WHERE d.node=?1 AND d.app=?2 AND d.lane=?3 AND o.hub_id=?4",
                    )?
                    .query_row(params![self.node, self.app, lane, self.hub_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                    })
                    .optional()?;
                if let Some((code, at)) = incident {
                    detail["delivery_error"] = json!(code);
                    detail["delivery_checked"] = json!(at);
                }
            }
            let (conflicts, created): (usize, Option<i64>) = if quarantine {
                self.db
                    .prepare_cached(
                        "SELECT count(*),min(created) FROM quarantine
                    WHERE node=?1 AND app=?2 AND lane=?3",
                    )?
                    .query_row(key, |r| Ok((r.get(0)?, r.get(1)?)))?
            } else {
                (0, None)
            };
            detail["quarantined"] = json!(conflicts);
            detail["first_conflict_at"] = json!(created);
            items.push(detail);
        }
        Ok(items)
    }
}

fn outbox_sql(bound: bool) -> String {
    let recipient = if bound { "hub_id" } else { "NULL" };
    format!(
        "SELECT count(*),count(*) FILTER(WHERE {recipient}=?4),
               count(*) FILTER(WHERE {recipient} IS NULL),
               min((SELECT min(json_extract(j.value,'$.at')) FROM json_each(
                  CASE WHEN json_valid(body) THEN body END,
                  CASE lane WHEN 'usage' THEN '$.records' ELSE '$.observations' END) j))
        FROM outbox WHERE node=?1 AND app=?2 AND lane=?3"
    )
}

// Gateway retries operate on measurements, not node upload batches. The
// ledger can reject a page without identifying the disputed row, so these
// counts represent suspect records, not confirmed individual conflicts.
fn gateways(dir: &Path, call: &Call, limit: usize, offset: usize) -> Result<Vec<Value>> {
    let path = dir.join("gateway.db");
    let Some(db) = reader(&path)? else {
        return Ok(vec![]);
    };
    let marked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='blocked_v2')",
        [],
        |r| r.get(0),
    )?;
    let incompatible = if marked {
        "sum(seq IN (SELECT seq FROM blocked_v2))"
    } else {
        "0"
    };
    let mut stmt = db.prepare(&format!(
        "
        SELECT node,count(*),min(json_extract(measurement,'$.at')),
               sum(conflicts>0),{incompatible}
        FROM inbox WHERE app=?1 AND (?4 IS NULL OR node=?4) GROUP BY node ORDER BY node LIMIT ?2 OFFSET ?3"
    ))?;
    let rows = stmt
        .query_map(
            params![call.app, limit, offset, crate::gateway::sender(call)],
            |r| {
                Ok(json!({
                    "node":r.get::<_,String>(0)?,"lane":"gateway","pending":r.get::<_,usize>(1)?,
                    "first_pending_at":r.get::<_,Option<i64>>(2)?,"disputed":r.get::<_,usize>(3)?,
                    "incompatible":r.get::<_,usize>(4)?
                }))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests;
