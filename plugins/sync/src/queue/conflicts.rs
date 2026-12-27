//! A complete receipt may isolate exact rejected row indices. Incomplete or
//! aggregate-only receipts must leave the entire original page staged.
use super::*;
use crate::collect::{Invoke, check_ack};
use anyhow::Context;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS quarantine(
    id INTEGER PRIMARY KEY AUTOINCREMENT, node TEXT NOT NULL, app TEXT NOT NULL, lane TEXT NOT NULL,
    created INTEGER NOT NULL, before_cursor TEXT, after_cursor TEXT, position INTEGER NOT NULL,
    source TEXT, hub_id TEXT, body TEXT NOT NULL, digest TEXT NOT NULL UNIQUE
);
CREATE INDEX IF NOT EXISTS unresolved ON quarantine(node,app,id);";

/// Only a verified replay against a *newer* local reading can retire an
/// isolated draft. An equal revision may be our own write after a lost
/// receipt. A local retention marker conveys no delivery information.
fn superseding_snapshot(batch: &Value, call: &mut Invoke<'_>) -> Result<Option<String>> {
    let review = call("telemetry.compare", batch.clone())?;
    if review["higher_revisions"] == 0 {
        return Ok(None);
    }
    ensure!(
        review["higher_revisions"] == 1
            && review["native_matches"] == 1
            && review["replayed"] == json!([0])
            && review["unchanged"] == 1
            && review["new"] == 0
            && review["conflicts"] == 0,
        "invalid comparison of isolated usage"
    );
    let snapshot = review["snapshot"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 256)
        .context("missing comparison stamp")?;
    Ok(Some(snapshot.to_owned()))
}

pub(super) fn split(
    db: &Connection,
    node: &str,
    app: &str,
    lane: &str,
    item: &Prepared,
    rejected: &[usize],
) -> Result<Option<Value>> {
    let mut body = item.batch.clone();
    if rejected.is_empty() && item.skip_upload.is_empty() {
        return Ok((item.count > 0).then_some(body));
    }
    // The comparisons happened before local ingest. While a staged page
    // was interrupted, an authoritative import may have changed one of the
    // original matches. Each list is strict, but their intersection is valid.
    for positions in [rejected, item.skip_upload.as_slice()] {
        ensure!(
            positions.windows(2).all(|pair| pair[0] < pair[1])
                && positions.last().is_none_or(|i| *i < item.count),
            "invalid conflict positions"
        );
    }
    let mut indices = rejected.to_vec();
    indices.extend_from_slice(&item.skip_upload);
    indices.sort_unstable();
    indices.dedup();
    let field = if lane == "usage" {
        "records"
    } else {
        "observations"
    };
    let rows = body[field]
        .as_array_mut()
        .context("missing batch records")?;
    ensure!(rows.len() == item.count, "invalid batch length");
    for index in indices.into_iter().rev() {
        let row = rows.remove(index);
        if rejected.binary_search(&index).is_err() {
            continue;
        }
        // A formerly acknowledged event can require local reconciliation,
        // but retrying it must never send it to a newly paired hub.
        let hub = item
            .hub_id
            .as_deref()
            .filter(|_| item.skip_upload.binary_search(&index).is_err());
        let isolated = serde_json::to_string(&json!({(field):[row]}))?;
        let digest = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(node, app, lane, hub, &isolated))?)
        );
        db.execute(
            "INSERT INTO quarantine
            (node,app,lane,created,before_cursor,after_cursor,position,source,hub_id,body,digest)
            SELECT node,app,lane,unixepoch(),cursor,?4,?5,?6,?7,?8,?9 FROM lanes
            WHERE node=?1 AND app=?2 AND lane=?3 ON CONFLICT(digest) DO NOTHING",
            params![
                node,
                app,
                lane,
                item.cursor,
                index,
                serde_json::to_string(&item.checkpoint)?,
                hub,
                isolated,
                digest
            ],
        )?;
    }
    Ok((!rows.is_empty()).then_some(body))
}

impl Queue {
    pub(super) fn quarantined(&self) -> Result<usize> {
        if !self.table("quarantine")? {
            return Ok(0);
        }
        Ok(self.db.query_row(
            "SELECT count(*) FROM quarantine WHERE node=?1 AND app=?2",
            (&self.node, &self.app),
            |r| r.get(0),
        )?)
    }
    pub fn conflicts(&self, after: i64) -> Result<Value> {
        if !self.table("quarantine")? {
            return Ok(json!({"conflicts":[],"has_more":false}));
        }
        let mut items = vec![];
        let mut stmt = self.db.prepare(
            "SELECT id,lane,created,position,body FROM quarantine
            WHERE node=?1 AND app=?2 AND id>?3 ORDER BY id LIMIT 51",
        )?;
        let mut rows = stmt.query(params![self.node, self.app, after])?;
        while let Some(row) = rows.next()? {
            if items.len() == 50 {
                return Ok(json!({"conflicts":items,"has_more":true}));
            }
            let body: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
            let original = body["records"].get(0).unwrap_or(&body["observations"][0]);
            items.push(json!({"id":row.get::<_,i64>(0)?,"lane":row.get::<_,String>(1)?,
                "at":row.get::<_,i64>(2)?,"position":row.get::<_,i64>(3)?,
                "event":original["id"],"revision":original["revision"],"observed_at":original["at"]}));
        }
        Ok(json!({"conflicts":items,"has_more":false}))
    }
    pub fn retry(&mut self, id: i64, req: &Call, call: &mut Invoke<'_>) -> Result<Value> {
        ensure!(self.table("quarantine")?, "conflict not found");
        let (lane, hub, body, digest): (String, Option<String>, String, String) = self
            .db
            .query_row(
                "SELECT lane,hub_id,body,digest FROM quarantine WHERE node=?1 AND app=?2 AND id=?3",
                params![self.node, self.app, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .context("conflict not found")?;
        let batch: Value = serde_json::from_str(&body)?;
        let mut preview = json!({"id":id,"digest":digest,"lane":lane,"original":batch});
        let superseded =
            if lane == "usage" && hub.is_some() && self.comparison != Comparison::Legacy {
                ensure!(
                    self.comparison == Comparison::Available,
                    "usage_compare_unavailable"
                );
                superseding_snapshot(&batch, call)?
            } else {
                None
            };
        let message = if let Some(snapshot) = &superseded {
            preview["superseded"] = json!(true);
            preview["ledger_snapshot"] = json!(snapshot);
            "本机已有更高修订。确认后仅移除被取代的隔离草稿。本次不会向中心发送草稿或更高修订，未核实中心是否收到过此事件。"
        } else if hub.is_some() {
            "只重试原始记录的本机入账。确认后按原配对关系继续补传，不再次扫描或查询配额。"
        } else {
            "仅重试原始记录的本机入账。不会向中心补传，也不再次扫描或查询配额。"
        };
        preview["message"] = json!(message);
        if req.phase == Phase::Preview {
            return Ok(preview);
        }
        ensure!(
            req.preview.as_ref() == Some(&preview),
            "conflict changed; preview again"
        );
        let ack = call("telemetry.ingest", batch.clone())?;
        ensure!(
            agentdrome_metrics::data_version(&batch) == 1 || ack["data_version"] == 2,
            "upgrade local ledger"
        );
        check_ack(&ack, 1)?;
        if superseded.is_some() {
            ensure!(
                ack["duplicates"] == 1 && ack.get("retired").is_none_or(|n| n == 0),
                "expected a duplicate of the superseding measurement"
            );
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = tx.execute(
            "DELETE FROM quarantine WHERE node=?1 AND app=?2 AND id=?3 AND digest=?4",
            params![self.node, self.app, id, digest],
        )?;
        ensure!(removed == 1, "conflict already processed");
        if let Some(binding) = hub.filter(|_| superseded.is_none()) {
            tx.execute(
                "INSERT INTO outbox(node,app,lane,body,hub_id) VALUES(?1,?2,?3,?4,?5)",
                params![self.node, self.app, lane, body, binding],
            )?;
        }
        tx.commit()?;
        if superseded.is_some() {
            return Ok(
                json!({"id":id,"status":"ok","superseded":true,"queued":false,
                "message":"已移除被本机更高修订取代的隔离草稿。本次未向中心发送任何修订，未核实中心是否收到过此事件。"}),
            );
        }
        Ok(json!({"id":id,"status":"ok"}))
    }
}
