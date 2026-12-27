use crate::state::State;
use agentdrome_plugin_sdk::Call;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub fn open(dir: &Path, apply: bool) -> Result<Connection> {
    let path = dir.join("demo.sqlite3");
    let read_existing = !apply && path.try_exists()?;
    let db = if read_existing {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
    } else if apply {
        Connection::open(path)?
    } else {
        Connection::open_in_memory()?
    };
    db.busy_timeout(Duration::from_secs(5))?;
    if !read_existing {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS state (
                id INTEGER PRIMARY KEY CHECK (id=1), snapshot TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS audit (
                revision INTEGER PRIMARY KEY, event TEXT NOT NULL);",
        )?;
    }
    Ok(db)
}

pub fn load(db: &Connection, audience: &str) -> Result<State> {
    let data: Option<String> = db
        .query_row("SELECT snapshot FROM state WHERE id=1", [], |r| r.get(0))
        .optional()?;
    let state: State = match data {
        Some(raw) => serde_json::from_str(&raw)?,
        None => State::new(audience),
    };
    ensure!(state.audience == audience, "演练数据与当前节点不符");
    Ok(state)
}

pub fn save(db: &Connection, state: &State, call: &Call, at: i64, result: &Value) -> Result<()> {
    let event = json!({
        "at":at,"revision":state.revision,"action":call.capability,"input":call.input,
        "state":result["state"], "reference":result["grant"]["reference"],
        "decision":result["decision"], "revocation":result["revocation"]
    });
    db.execute(
        "INSERT INTO state (id,snapshot) VALUES (1,?1)
          ON CONFLICT(id) DO UPDATE SET snapshot=excluded.snapshot",
        [serde_json::to_string(state)?],
    )?;
    db.execute(
        "INSERT INTO audit (revision,event) VALUES (?1,?2)",
        params![state.revision, event.to_string()],
    )?;
    db.execute("DELETE FROM audit WHERE revision<=?1-100", [state.revision])?;
    ensure!(load(db, &state.audience)? == *state, "委托状态回读失败");
    Ok(())
}

pub fn audit(db: &Connection, state: &State) -> Result<Value> {
    let mut statement = db.prepare("SELECT event FROM audit ORDER BY revision DESC LIMIT 100")?;
    let mut entries = Vec::<Value>::new();
    for row in statement.query_map([], |r| r.get::<_, String>(0))? {
        entries.push(serde_json::from_str(&row?)?);
    }
    Ok(json!({"demo":true,"audience":state.audience,"revision":state.revision,"entries":entries}))
}
