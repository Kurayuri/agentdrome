//! Failed target lookups should not throttle other bindings. The retry window
//! and the exact observation to replay are durable before the first ingest.
use super::*;
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS quota_backoff(
    node TEXT NOT NULL, app TEXT NOT NULL, lane TEXT NOT NULL,
    failures INTEGER NOT NULL, retry_at INTEGER NOT NULL,
    PRIMARY KEY(node,app,lane)
);";

impl Queue {
    pub fn backoff(&self, lane: &str, now: i64) -> Result<Option<i64>> {
        if !self.table("quota_backoff")? {
            return Ok(None);
        }
        Ok(self.db.query_row(
            "SELECT retry_at FROM quota_backoff WHERE node=?1 AND app=?2 AND lane=?3 AND retry_at>?4",
            params![self.node,self.app,lane,now],|r|r.get(0)).optional()?)
    }

    pub fn stage_observation(
        &self,
        lane: &str,
        item: &mut Prepared,
        status: &str,
        now: i64,
    ) -> Result<Option<i64>> {
        let tx = self.db.unchecked_transaction()?;
        self.stage(lane, item)?;
        let key = (&self.node, &self.app, lane);
        if status == "ok" {
            tx.execute(
                "DELETE FROM quota_backoff WHERE node=?1 AND app=?2 AND lane=?3",
                key,
            )?;
        } else {
            let failed: u32 = tx
                .query_row(
                    "SELECT failures FROM quota_backoff WHERE node=?1 AND app=?2 AND lane=?3",
                    key,
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_default();
            let base = if status == "rate_limited" { 60 } else { 15 };
            let delay = (base << failed.min(8)).min(3600);
            tx.execute(
                "INSERT OR REPLACE INTO quota_backoff VALUES (?1,?2,?3,?4,?5)",
                params![
                    self.node,
                    self.app,
                    lane,
                    failed.saturating_add(1),
                    now + delay
                ],
            )?;
        }
        tx.commit()?;
        self.backoff(lane, now)
    }
}
