//! Bound the public audit separately from replay protection. Completed
//! receipts retain no provider, request content, session hash or timestamp.
//! Keep retired request IDs unlinked to the receipt for each attempt.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

const HISTORY_LIMIT: usize = 256;

pub(super) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS proxy_boots(
            boot TEXT PRIMARY KEY, retired INTEGER NOT NULL
        ) WITHOUT ROWID;
        CREATE UNIQUE INDEX IF NOT EXISTS live_proxy_boot ON proxy_boots(retired) WHERE retired=0;
        CREATE TABLE IF NOT EXISTS closed_attempts(
            attempt BLOB PRIMARY KEY, app TEXT NOT NULL, boot BLOB NOT NULL, outcome TEXT NOT NULL, filter_failure TEXT
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS closed_requests(
            request_id BLOB PRIMARY KEY
        ) WITHOUT ROWID;",
    )?;
    let has_stage: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('closed_attempts')
            WHERE name='filter_failure')",
        [],
        |row| row.get(0),
    )?;
    if !has_stage {
        db.execute(
            "ALTER TABLE closed_attempts ADD COLUMN filter_failure TEXT",
            [],
        )?;
    }
    Ok(())
}

pub(super) fn current(db: &Connection, boot: Uuid, now: i64) -> Result<bool> {
    let id = boot.to_string();
    let retired: Option<bool> = db
        .query_row(
            "SELECT retired FROM proxy_boots WHERE boot=?1",
            [&id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(retired) = retired {
        return Ok(!retired);
    }
    // One boot spans both applications. Also retire epochs from an older
    // controller that recorded attempts before tracking the current boot.
    db.execute(
        "INSERT OR IGNORE INTO proxy_boots(boot,retired)
        SELECT DISTINCT boot,1 FROM attempts WHERE boot<>?1",
        [&id],
    )?;
    db.execute("UPDATE proxy_boots SET retired=1 WHERE retired=0", [])?;
    db.execute("INSERT INTO proxy_boots VALUES(?1,0)", [&id])?;
    // A host restart supplies no evidence of an upstream failure. Preserve
    // the charge and forbid retries without opening every provider circuit.
    db.execute(
        "UPDATE attempts SET outcome='unknown',finished_at=?1
        WHERE boot<>?2 AND outcome='pending'",
        params![now, id],
    )?;
    for app in ["codex", "agy"] {
        prune(db, app)?;
    }
    Ok(true)
}

pub(super) fn replay(db: &Connection, attempt: Uuid, request: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM closed_attempts WHERE attempt=?1)
        OR EXISTS(SELECT 1 FROM closed_requests WHERE request_id=?2)",
        params![attempt.as_bytes().as_slice(), request.as_bytes().as_slice()],
        |row| row.get(0),
    )?)
}

pub(super) fn receipt(
    db: &Connection,
    app: &str,
    boot: &str,
    attempt: &str,
    outcome: &str,
    stage: Option<&str>,
) -> Result<bool> {
    let boot = Uuid::parse_str(boot)?;
    let attempt = Uuid::parse_str(attempt)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM closed_attempts
        WHERE attempt=?1 AND app=?2 AND boot=?3 AND outcome=?4 AND filter_failure IS ?5)",
        params![
            attempt.as_bytes().as_slice(),
            app,
            boot.as_bytes().as_slice(),
            outcome,
            stage
        ],
        |row| row.get(0),
    )?)
}

pub(super) fn prune(db: &Connection, app: &str) -> Result<()> {
    // Never evict an in-flight attempt. Archiving any attempt closes its
    // request to further dispatch, including a delayed otherwise-safe retry.
    let mut query = db.prepare(
        "DELETE FROM attempts WHERE seq IN (
        SELECT seq FROM attempts WHERE app=?1 AND outcome<>'pending'
        ORDER BY seq DESC LIMIT -1 OFFSET ?2)
        RETURNING attempt,boot,request_id,outcome,filter_failure",
    )?;
    let mut expired = query.query(params![app, HISTORY_LIMIT])?;
    while let Some(row) = expired.next()? {
        let parse =
            |column| -> Result<Uuid> { Ok(Uuid::parse_str(&row.get::<_, String>(column)?)?) };
        let (attempt, boot, request) = (parse(0)?, parse(1)?, parse(2)?);
        let outcome = row.get::<_, String>(3)?;
        let stage = row.get::<_, Option<String>>(4)?;
        db.execute(
            "INSERT INTO closed_attempts VALUES(?1,?2,?3,?4,?5)",
            params![
                attempt.as_bytes().as_slice(),
                app,
                boot.as_bytes().as_slice(),
                outcome,
                stage
            ],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO closed_requests VALUES(?1)",
            [request.as_bytes().as_slice()],
        )?;
    }
    Ok(())
}
