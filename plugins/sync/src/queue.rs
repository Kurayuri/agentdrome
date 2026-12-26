use agentdrome_plugin_sdk::{Call, Phase, Role};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS lanes (
    node TEXT NOT NULL, app TEXT NOT NULL, lane TEXT NOT NULL, cursor TEXT,
    staged TEXT, last_success INTEGER, last_error TEXT, checked INTEGER,
    PRIMARY KEY(node,app,lane)
);
CREATE TABLE IF NOT EXISTS usage_progress (
    node TEXT NOT NULL, app TEXT NOT NULL, cursor TEXT NOT NULL,
    has_more INTEGER NOT NULL, remaining INTEGER, deferred INTEGER NOT NULL,
    PRIMARY KEY(node,app)
);
CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT, node TEXT NOT NULL, app TEXT NOT NULL,
    lane TEXT NOT NULL, body TEXT NOT NULL, hub_id TEXT
);
CREATE INDEX IF NOT EXISTS delivery_order ON outbox(node,app,lane,id);";

#[derive(Serialize, Deserialize)]
pub struct Prepared {
    // A retry may run after the user has changed the pairing. Never infer a
    // destination from the new pairing when committing a previous attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    pub cursor: Option<String>,
    pub batch: Value,
    pub count: usize,
    pub more: bool,
    // Staged batches from 0.1.0 must still serialize byte-for-byte on retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    pub deferred: u64,
}

pub struct Queue {
    db: Connection,
    node: String,
    pub app: String,
    hub_id: Option<String>,
}

pub fn destination(call: &Call) -> Option<&str> {
    call.hub_id
        .as_deref()
        .filter(|id| call.role == Role::Node && !id.trim().is_empty())
}

fn has_binding(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('outbox') WHERE name='hub_id')",
        [],
        |row| row.get(0),
    )?)
}

struct Head {
    id: i64,
    body: String,
    digest: String,
}

impl Queue {
    pub fn open(dir: &Path, call: &Call) -> Result<Self> {
        let path = dir.join("delivery.db");
        let db = if call.phase == Phase::Apply {
            std::fs::create_dir_all(dir)?;
            let mut db = Connection::open(path)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA)?;
            if !has_binding(&tx)? {
                // Keep previously unbound messages for inspection. There is no
                // reliable way to assign their recipient retroactively.
                tx.execute_batch("ALTER TABLE outbox ADD COLUMN hub_id TEXT")?;
            }
            tx.commit()?;
            db
        } else if path.try_exists()? {
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
        } else {
            let db = Connection::open_in_memory()?;
            db.execute_batch(SCHEMA)?;
            db
        };
        db.busy_timeout(Duration::from_secs(5))?;
        let bound = has_binding(&db)?;
        Ok(Self {
            db,
            node: call.node.clone(),
            app: call.app.clone(),
            hub_id: destination(call).filter(|_| bound).map(str::to_owned),
        })
    }

    pub fn state(&self, lane: &str) -> Result<(Option<String>, Option<Prepared>)> {
        let (cursor, staged): (Option<String>, Option<String>) = self
            .db
            .query_row(
                "SELECT cursor,staged FROM lanes WHERE node=?1 AND app=?2 AND lane=?3",
                params![self.node, self.app, lane],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        Ok((
            cursor,
            staged.map(|s| serde_json::from_str(&s)).transpose()?,
        ))
    }

    /// Persist the exact local attempt first. An interrupted write gets retried with
    /// the original observation ID even if a fresh quota read would create another.
    pub fn stage(&self, lane: &str, item: &mut Prepared) -> Result<()> {
        item.hub_id.clone_from(&self.hub_id);
        let changed = self.db.execute(
            "INSERT INTO lanes(node,app,lane,staged) VALUES (?1,?2,?3,?4)
            ON CONFLICT(node,app,lane) DO UPDATE SET staged=excluded.staged WHERE staged IS NULL",
            params![self.node, self.app, lane, serde_json::to_string(item)?],
        )?;
        ensure!(changed == 1, "collection already staged");
        Ok(())
    }

    /// Both mutation points follow local acknowledgement and share a transaction.
    pub fn commit(&mut self, lane: &str, item: &Prepared) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n=tx.execute("UPDATE lanes SET cursor=?4,staged=NULL,last_success=unixepoch(),last_error=NULL,checked=unixepoch()
            WHERE node=?1 AND app=?2 AND lane=?3 AND staged=?5",
            params![self.node,self.app,lane,item.cursor,serde_json::to_string(item)?])?;
        ensure!(n == 1, "staged batch changed");
        if lane == "usage" {
            tx.execute(
                "INSERT OR REPLACE INTO usage_progress
                 (node, app, cursor, has_more, remaining, deferred) VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    self.node,
                    self.app,
                    item.cursor,
                    item.more,
                    item.remaining,
                    item.deferred
                ],
            )?;
        }
        if let Some(hub_id) = &item.hub_id
            && item.count > 0
        {
            tx.execute(
                "INSERT INTO outbox(node,app,lane,body,hub_id) VALUES(?1,?2,?3,?4,?5)",
                params![
                    self.node,
                    self.app,
                    lane,
                    serde_json::to_string(&item.batch)?,
                    hub_id
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn failed(&self, lane: &str, code: &str) -> Result<()> {
        self.db.execute("INSERT INTO lanes(node,app,lane,last_error,checked) VALUES(?1,?2,?3,?4,unixepoch())
            ON CONFLICT(node,app,lane) DO UPDATE SET last_error=excluded.last_error,checked=excluded.checked",
            params![self.node,self.app,lane,code])?;
        Ok(())
    }

    fn head(&self, lane: &str) -> Result<Option<Head>> {
        let Some(hub) = &self.hub_id else {
            return Ok(None);
        };
        let head=self.db.query_row(
            "SELECT id,body FROM outbox WHERE node=?1 AND app=?2 AND lane=?3 AND hub_id=?4 ORDER BY id LIMIT 1",
            params![self.node,self.app,lane,hub],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
        let Some((id, body)) = head else {
            return Ok(None);
        };
        let contents = serde_json::to_vec(&(&self.node, &self.app, lane, hub, id, &body))?;
        let digest = format!("{:x}", Sha256::digest(contents));
        Ok(Some(Head { id, body, digest }))
    }

    pub fn pending(&self, lane: &str) -> Result<Value> {
        match self.head(lane)? {
            Some(head) => Ok(
                json!({"id":head.id,"digest":head.digest,"batch":serde_json::from_str::<Value>(&head.body)?}),
            ),
            None => Ok(json!({"id":null})),
        }
    }

    pub fn ack(&self, lane: &str, id: i64, digest: &str, apply: bool) -> Result<Value> {
        let head = self
            .head(lane)?
            .ok_or_else(|| anyhow::anyhow!("no matching upload pending"))?;
        ensure!(
            head.id == id && head.digest == digest,
            "unexpected or stale upload acknowledgement"
        );
        if apply {
            let n = self.db.execute(
                "DELETE FROM outbox WHERE id=?4 AND body=?5 AND id=(
                SELECT min(id) FROM outbox WHERE node=?1 AND app=?2 AND lane=?3 AND hub_id=?6)",
                params![self.node, self.app, lane, id, head.body, self.hub_id],
            )?;
            ensure!(n == 1, "unexpected or stale upload acknowledgement");
        }
        Ok(json!({"id":id,"acknowledged":apply}))
    }

    pub fn count(&self) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM outbox WHERE node=?1 AND app=?2",
            params![self.node, self.app],
            |r| r.get(0),
        )?)
    }

    /// A quota refresh alone says nothing about whether sessions have been
    /// scanned. Never report the progress of an unacknowledged page, or that
    /// of a different cursor after running an older version of the plugin.
    fn usage_health(&self) -> Result<Value> {
        let mut status = json!({});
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
        status["last_success"] = json!(success);
        status["last_error"] = json!(error);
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

    pub fn health(&self) -> Result<Value> {
        let scheduled = std::env::var("AGENTDROME_SYNC_SECONDS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|n| n > 0);
        let quota = std::env::var("AGENTDROME_SYNC_QUOTA").as_deref() == Ok("1");
        let success: Option<i64> = self.db.query_row(
            "SELECT max(last_success) FROM lanes WHERE node=?1 AND app=?2",
            params![self.node, self.app],
            |r| r.get(0),
        )?;
        let error: Option<String> = self
            .db
            .query_row(
                "SELECT last_error FROM lanes WHERE node=?1 AND app=?2 AND last_error IS NOT NULL
            ORDER BY checked DESC,lane LIMIT 1",
                params![self.node, self.app],
                |r| r.get(0),
            )
            .optional()?;
        let pending = self.count()?;
        let paused = if let Some(hub_id) = &self.hub_id {
            self.db.query_row(
                "SELECT count(*) FROM outbox WHERE node=?1 AND app=?2 AND hub_id IS NOT ?3",
                params![self.node, self.app, hub_id],
                |r| r.get::<_, u64>(0),
            )?
        } else {
            pending
        };
        let mut result = json!({"app":self.app,"pending":pending,"paused":paused,"scheduled":scheduled,
            "quota":quota, "usage":self.usage_health()?});
        if let Some(ts) = success {
            result["last_success"] = json!(ts);
        }
        if let Some(code) = error {
            result["last_error"] = json!(code);
        } else if paused > 0 {
            result["last_error"] = json!("hub_binding_changed");
        }
        Ok(result)
    }
}
