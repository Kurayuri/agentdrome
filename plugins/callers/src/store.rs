use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::{path::Path, time::Duration};

pub fn open(dir: &Path, write: bool) -> Result<Connection> {
    let path = dir.join("callers.sqlite3");
    let db = if write {
        std::fs::create_dir_all(dir)?;
        Connection::open(path)?
    } else if path.try_exists()? {
        return Ok(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?);
    } else {
        Connection::open_in_memory()?
    };
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS callers(
           app TEXT NOT NULL, caller TEXT NOT NULL, policy TEXT NOT NULL,
           enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
           day INTEGER NOT NULL DEFAULT 0,
           used INTEGER NOT NULL DEFAULT 0 CHECK(used >= 0),
           PRIMARY KEY(app,caller));
         CREATE TABLE IF NOT EXISTS boots(
           id BLOB PRIMARY KEY, retired INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS claims(
           attempt BLOB PRIMARY KEY, app TEXT NOT NULL, boot BLOB NOT NULL, outcome TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS inflight ON claims(outcome) WHERE outcome='pending';
         CREATE TABLE IF NOT EXISTS audit(
           seq INTEGER PRIMARY KEY, attempt BLOB UNIQUE NOT NULL REFERENCES claims(attempt),
           at INTEGER NOT NULL, app TEXT NOT NULL, caller TEXT NOT NULL, revision INTEGER NOT NULL,
           provider_id TEXT NOT NULL, provider_revision INTEGER NOT NULL, model TEXT NOT NULL,
           policy TEXT NOT NULL, reason TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS recent ON audit(app,caller,seq DESC);",
    )?;
    Ok(db)
}

pub fn midnight(at: i64) -> i64 {
    at.div_euclid(86400) * 86400
}

pub fn active(db: &Connection, app: &str, caller: &str) -> Result<u32> {
    Ok(db.query_row(
        "SELECT count(*) FROM claims c JOIN audit a USING(attempt)
         WHERE c.outcome='pending' AND a.app=?1 AND a.caller=?2",
        [app, caller],
        |r| r.get(0),
    )?)
}
