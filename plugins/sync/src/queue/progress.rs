//! Public progress is compact, scoped by source node and app, and contains
//! no paths. Successful coverage belongs to the last committed usage page.
use super::*;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS scan_progress(
    node TEXT NOT NULL,app TEXT NOT NULL,started INTEGER,coverage TEXT,profiles INTEGER,
    PRIMARY KEY(node,app)
);";

#[derive(Serialize, Deserialize)]
pub struct Coverage {
    pub state: String,
    pub profiles: Option<u64>,
}

pub(super) fn save(tx: &Connection, node: &str, app: &str, item: &Prepared) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO scan_progress(node,app,started,coverage,profiles)
        VALUES(?1,?2,NULL,?3,?4)",
        params![
            node,
            app,
            item.coverage.as_ref().map(|v| &v.state),
            item.coverage.as_ref().and_then(|v| v.profiles)
        ],
    )?;
    Ok(())
}

impl Queue {
    pub fn scanning(&self, active: bool) -> Result<()> {
        self.db.execute("INSERT INTO scan_progress(node,app,started) VALUES(?1,?2,CASE WHEN ?3 THEN unixepoch() END)
            ON CONFLICT(node,app) DO UPDATE SET started=excluded.started",
            params![self.node,self.app,active])?;
        Ok(())
    }
    /// A quota refresh alone says nothing about whether sessions have been
    /// scanned. Never report the progress of an unacknowledged page, or that
    /// of a different cursor after running an older version of the plugin.
    pub(super) fn usage_health(&self) -> Result<Value> {
        let mut status = json!({});
        if self.table("scan_progress")? {
            let prior=self.db.query_row(
                "SELECT started,coverage,profiles,unixepoch() FROM scan_progress WHERE node=?1 AND app=?2",
                (&self.node,&self.app),|r|Ok((r.get::<_,Option<i64>>(0)?,r.get::<_,Option<String>>(1)?,
                    r.get::<_,Option<usize>>(2)?,r.get::<_,i64>(3)?))).optional()?;
            if let Some((started, coverage, profiles, now)) = prior {
                if let Some(s) = started {
                    status["started"] = json!(s);
                    status["scanning"] = json!(now < s + 90);
                    status["interrupted"] = json!(now >= s + 90);
                }
                if let Some(name) = coverage {
                    status["coverage"] = json!(name);
                    status["managed_profiles"] = json!(profiles);
                }
            }
        }

        let Some((success, error, cursor)) = self
            .db
            .query_row(
                "SELECT last_success, last_error, cursor FROM lanes
             WHERE node=?1 AND app=?2 AND lane='usage'",
                params![self.node, self.app],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(status);
        };
        if let Some(cp) = self.checkpoint()? {
            status["checkpoint"] = json!(cp);
            status["rescan_required"] = json!(!cp.compatible(self.collector.as_ref()));
        }
        if self.requires_review()? {
            status["last_error"] = json!("binding_review_required");
        }
        status["last_success"] = json!(success);
        if status.get("last_error").is_none() {
            status["last_error"] = json!(error);
        }
        // A read against a 0.1.0 ledger must not migrate or rewrite it.
        if cursor.is_some() && self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='usage_progress')",
            [], |row| row.get::<_, bool>(0),
        )? {
            let progress = self.db.query_row(
                "SELECT has_more, remaining, deferred FROM usage_progress
                 WHERE node=?1 AND app=?2 AND cursor=?3",
                params![self.node, self.app, cursor],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<u64>>(1)?, row.get::<_, u64>(2)?)),
            ).optional()?;
            if let Some((more, remaining, deferred)) = progress {
                status["has_more"] = json!(more);
                status["remaining"] = json!(remaining);
                status["deferred"] = json!(deferred);
            }
        }
        Ok(status)
    }
}
