mod backoff;
mod conflicts;
mod progress;
pub use progress::Coverage;
mod delivery;
mod discovery;
pub use delivery::health_schema;
mod checkpoint;
use agentdrome_plugin_sdk::{Call, Phase, Role};
use anyhow::{Result, ensure};
pub use checkpoint::{Checkpoint, Collector};
pub use discovery::destinations;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS checkpoints (
    node TEXT NOT NULL, app TEXT NOT NULL, cursor TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(node,app)
);
CREATE TABLE IF NOT EXISTS delivery_issues (
    node TEXT NOT NULL, app TEXT NOT NULL, lane TEXT NOT NULL, id INTEGER NOT NULL,
    code TEXT NOT NULL, checked INTEGER NOT NULL, PRIMARY KEY(node,app,lane)
);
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Checkpoint>,
    // Determined before the first ledger write. A retry must deliver a
    // newly inserted row even when the second receipt calls it a duplicate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_upload: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
}

impl Prepared {
    // Recompute from the durable batch after a crash or a rejected receipt.
    // Recording a failure is a successful write, not a successful query.
    pub(super) fn measurement_error(&self, lane: &str) -> Option<&'static str> {
        (lane == "quota" && self.batch["observations"][0]["status"] != "ok")
            .then_some("quota_unavailable")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    // The frozen v1 protocol had no dependency resolution metadata.
    Legacy,
    Unavailable,
    Available,
}

pub struct Queue {
    db: Connection,
    pub(super) node: String,
    pub app: String,
    pub collector: Option<Collector>,
    pub bound: bool,
    pub comparison: Comparison,
    pub(super) hub_id: Option<String>,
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

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    db.execute_batch(conflicts::SCHEMA)?;
    db.execute_batch(backoff::SCHEMA)?;
    db.execute_batch(progress::SCHEMA)?;
    if !has_binding(db)? {
        // A queue created before pairing support has no reliable recipient.
        db.execute_batch("ALTER TABLE outbox ADD COLUMN hub_id TEXT")?;
    }
    Ok(())
}

struct Head {
    id: i64,
    body: String,
    digest: String,
}

/// Another process may have created the SQLite file without committing its
/// schema yet. Treat that short window as an empty queue, but propagate errors
/// from a non-empty, incompatible or damaged database.
pub(crate) fn reader(path: &Path) -> Result<Option<Connection>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(5))?;
    let initialized: bool =
        db.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema)", [], |r| {
            r.get(0)
        })?;
    Ok(initialized.then_some(db))
}

impl Queue {
    pub fn open(dir: &Path, call: &Call) -> Result<Self> {
        let path = dir.join("delivery.db");
        let db = if call.phase == Phase::Apply {
            std::fs::create_dir_all(dir)?;
            let mut db = Connection::open(path)?;
            db.busy_timeout(Duration::from_secs(5))?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            initialize(&tx)?;
            tx.commit()?;
            db
        } else if let Some(db) = reader(&path)? {
            db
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
            collector: None,
            bound: false,
            comparison: Comparison::Legacy,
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
        self.settle(lane, item, &[])
    }
    pub fn settle(&mut self, lane: &str, item: &Prepared, rejected: &[usize]) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let accepted = conflicts::split(&tx, &self.node, &self.app, lane, item, rejected)?;
        let n = tx.execute(
            "UPDATE lanes SET cursor=?4,staged=NULL,
            last_success=CASE WHEN ?6 IS NULL THEN unixepoch() ELSE last_success END,
            last_error=?6,checked=unixepoch()
            WHERE node=?1 AND app=?2 AND lane=?3 AND staged=?5",
            params![
                self.node,
                self.app,
                lane,
                item.cursor,
                serde_json::to_string(item)?,
                item.measurement_error(lane)
            ],
        )?;
        ensure!(n == 1, "staged batch changed");
        if lane == "usage" {
            progress::save(&tx, &self.node, &self.app, item)?;
            if let Some(cp) = &item.checkpoint {
                tx.execute(
                    "INSERT OR REPLACE INTO checkpoints(node,app,cursor,body) VALUES(?1,?2,?3,?4)",
                    params![self.node, self.app, item.cursor, serde_json::to_string(cp)?],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM checkpoints WHERE node=?1 AND app=?2",
                    (&self.node, &self.app),
                )?;
            }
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
        if let (Some(hub_id), Some(accepted)) = (&item.hub_id, accepted) {
            tx.execute(
                "INSERT INTO outbox(node,app,lane,body,hub_id) VALUES(?1,?2,?3,?4,?5)",
                params![
                    self.node,
                    self.app,
                    lane,
                    serde_json::to_string(&accepted)?,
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
        let digest =
            agentdrome_plugin_sdk::delivery_digest(&self.node, &self.app, lane, hub, id, &body)?;
        Ok(Some(Head { id, body, digest }))
    }

    pub fn pending(&self, lane: &str) -> Result<Value> {
        match self.head(lane)? {
            Some(head) => {
                let body = serde_json::from_str::<Value>(&head.body)?;
                let v = agentdrome_metrics::data_version(&body);
                let mut out = json!({"id":head.id,"digest":head.digest,"batch":body});
                if v > 1 {
                    out["data_version"] = json!(v);
                }
                Ok(out)
            }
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

    pub fn blocked(&self, lane: &str, id: i64, digest: &str, code: &str) -> Result<Value> {
        ensure!(
            matches!(code, "upgrade_hub" | "hub_conflict" | "unconfirmed"),
            "invalid delivery error"
        );
        self.ack(lane, id, digest, false)?;
        self.db.execute(
            "INSERT OR REPLACE INTO delivery_issues VALUES (?1,?2,?3,?4,?5,unixepoch())",
            params![self.node, self.app, lane, id, code],
        )?;
        Ok(json!({"id":id,"blocked":code}))
    }

    pub fn count(&self) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM outbox WHERE node=?1 AND app=?2",
            params![self.node, self.app],
            |r| r.get(0),
        )?)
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
        let staged: u64 = self.db.query_row(
            "SELECT count(*) FROM lanes WHERE node=?1 AND app=?2 AND staged IS NOT NULL",
            (&self.node, &self.app),
            |r| r.get(0),
        )?;
        result["staged"] = json!(staged);
        result["quarantined"] = json!(self.quarantined()?);
        if self.table("delivery_issues")? {
            let mut issues=self.db.prepare("SELECT d.lane,d.code,d.checked FROM delivery_issues d JOIN outbox o ON o.id=d.id
                AND o.node=d.node AND o.app=d.app AND o.lane=d.lane WHERE d.node=?1 AND d.app=?2 AND o.hub_id=?3 ORDER BY d.checked DESC")?;
            let failures = issues
                .query_map(params![self.node, self.app, self.hub_id], |r| {
                    Ok(json!({
                "lane":r.get::<_,String>(0)?,"code":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?}))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if let Some(first) = failures.first() {
                result["last_error"] = first["code"].clone();
            }
            result["delivery_issues"] = json!(failures);
        }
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
