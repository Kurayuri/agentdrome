//! Disposable review evidence. The outbox, scanner checkpoints and ledger are
//! never changed here. Persist only opaque cursor state and hashed identities.
use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::path::Path;

pub(super) struct Cache {
    db: Connection,
    key: String,
}

impl Cache {
    pub fn open(dir: &Path, app: &str, validation: bool) -> Result<Self> {
        let db = Connection::open_with_flags(
            dir.join("reviews.db"),
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS sessions (
              slot TEXT PRIMARY KEY,context TEXT NOT NULL,updated INTEGER NOT NULL,state TEXT
            );
            CREATE TABLE IF NOT EXISTS seen (
              slot TEXT REFERENCES sessions(slot) ON DELETE CASCADE,
              event BLOB NOT NULL, PRIMARY KEY(slot,event)
            ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            db,
            key: format!(
                "{app}:{}",
                if validation { "validation" } else { "preview" }
            ),
        })
    }

    /// Serialized per review database only. A timeout rolls back the current
    /// slice, leaving the last completed slice intact for a later preview.
    pub fn step(
        &mut self,
        context: &str,
        after: Option<&str>,
        run: impl FnOnce(&Connection, &str, &mut Progress) -> Result<Value>,
    ) -> Result<Value> {
        let slot = &self.key;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM sessions WHERE updated < unixepoch()-86400 OR (slot=?1 AND context<>?2)",
            (slot, context),
        )?;
        let saved: Option<String> = tx
            .query_row(
                "SELECT state FROM sessions WHERE slot=?1 AND context=?2",
                (slot, context),
                |r| r.get(0),
            )
            .optional()?;
        let mut progress = if let Some(body) = saved {
            serde_json::from_str::<Progress>(&body)?
        } else {
            tx.execute(
                "INSERT INTO sessions(slot,context,updated) VALUES(?1,?2,unixepoch())",
                (slot, context),
            )?;
            Progress::new()
        };
        if let Some(expected) = after {
            ensure!(
                progress.digest == expected,
                "review checkpoint changed during validation"
            );
        }
        let result = run(&tx, slot, &mut progress);
        if result.as_ref().is_ok_and(|r| r["continuable"] == true) {
            tx.execute(
                "UPDATE sessions SET state=?2,updated=unixepoch() WHERE slot=?1",
                params![slot, serde_json::to_string(&progress)?],
            )?;
        } else {
            // Completed and rejected evidence are never reusable. Also allow
            // a fresh attempt if a stale cursor was rejected by the source.
            tx.execute("DELETE FROM sessions WHERE slot=?1", [slot])?;
        }
        tx.commit()?;
        result
    }
}

pub(super) fn unique(db: &Connection, key: &str, records: &[Value]) -> Result<bool> {
    let mut insert = db.prepare_cached("INSERT OR IGNORE INTO seen(slot,event) VALUES(?1,?2)")?;
    for row in records {
        let id = row["id"].as_str().context("missing event ID")?;
        let public =
            agentdrome_metrics::observed::supplement_ref(id).unwrap_or_else(|| id.to_owned());
        let hash = Sha256::digest(public.as_bytes());
        if insert.execute((key, &hash[..]))? != 1 {
            return Ok(false);
        }
    }
    Ok(true)
}
