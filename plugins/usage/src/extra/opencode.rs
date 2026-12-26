//! Read a consistent OpenCode SQLite snapshot. The input and collector
//! databases are separate connections and are never attached to one another.
use super::{cache::Sink, count, event, files, key};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, limits::Limit};
use serde_json::Value;
use std::{fs, io::ErrorKind, path::Path};
use url::Url;

pub fn sidecars(path: &Path) -> Result<String> {
    let mut wal = None;
    let mut shared = false;
    for ext in ["-journal", "-wal", "-shm"] {
        let mut other = path.as_os_str().to_os_string();
        other.push(ext);
        let file = Path::new(&other);
        match fs::symlink_metadata(file) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Ok(m) if m.is_file() => (),
            _ => anyhow::bail!("invalid database sidecar"),
        }
        match ext {
            "-wal" => wal = Some(files::stamp(file)?),
            "-shm" => shared = true,
            _ => anyhow::bail!("pending database recovery"),
        }
    }
    // Never create a missing WAL index or read a stale main file alone.
    ensure!(wal.is_some() == shared, "incomplete WAL state");
    Ok(wal.unwrap_or_default())
}

pub fn parse(path: &Path, sink: &mut Sink<'_>) -> Result<()> {
    // An unsupported or busy source database is a deferred input, not
    // corruption of the collector's own SQLite journal.
    scan(path, sink).map_err(|_| anyhow::anyhow!("unavailable OpenCode input"))
}

fn scan(path: &Path, sink: &mut Sink<'_>) -> Result<()> {
    let mut uri = Url::from_file_path(path).map_err(|_| anyhow::anyhow!("invalid input path"))?;
    uri.set_query(Some(if sidecars(path)?.is_empty() {
        "mode=ro&immutable=1"
    } else {
        "mode=ro"
    }));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (4 * files::MAX_LINE) as i32);
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN;")?;
    let layouts = [("session", "message"), ("session_v2", "session_message")];
    let mut available = [false; 2];
    for (i, (sessions, messages)) in layouts.iter().enumerate() {
        let valid = table(&db, sessions, &["id"])?;
        let details = table(&db, messages, &["id", "session_id", "time_updated", "data"])?;
        ensure!(valid == details, "incomplete OpenCode layout");
        if details && i == 1 {
            ensure!(table(&db, messages, &["type"])?, "missing message type");
        }
        available[i] = valid;
    }
    ensure!(available.iter().any(|v| *v), "unsupported OpenCode layout");
    for (i, (sessions, messages)) in layouts.iter().enumerate() {
        if !available[i] {
            continue;
        }
        // Migration preserves IDs. Select the latest copy before checking
        // completion, or an unfinished edit could resurrect a stale message.
        let kind = if i == 1 { "m.type" } else { "NULL" };
        // SQLite can read a column's octet length from the record header
        // without materializing a multi-megabyte message into the VM.
        let max = files::MAX_LINE;
        let mut sql = format!(
            "SELECT m.session_id,m.id,m.time_updated,{kind},
                    CASE WHEN octet_length(m.data)<={max} THEN m.data END
            FROM {messages} m WHERE EXISTS(SELECT 1 FROM {sessions} s WHERE s.id=m.session_id)"
        );
        if available[1 - i] {
            let other = layouts[1 - i].1;
            let newer = if i == 1 { ">" } else { ">=" };
            sql.push_str(&format!(" AND NOT EXISTS(SELECT 1 FROM {other} n
                WHERE n.session_id=m.session_id AND n.id=m.id AND n.time_updated {newer} m.time_updated)"));
        }
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let session = row.get_ref(0)?.as_str().ok().and_then(key);
            let id = row.get_ref(1)?.as_str().ok().and_then(key);
            let updated = row.get_ref(2)?.as_i64().ok();
            let role = row.get_ref(3)?.as_str().ok();
            if i == 1 && !matches!(role, Some("assistant" | "compaction")) {
                continue;
            }
            let data = row
                .get_ref(4)?
                .as_str()
                .ok()
                .filter(|v| v.len() <= files::MAX_LINE);
            let Some(data) = data.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
                sink.deferred = true;
                continue;
            };
            if i == 0 && data["role"] != "assistant" {
                continue;
            }
            let (Some(session), Some(id), Some(updated)) = (session, id, updated) else {
                sink.deferred = true;
                continue;
            };
            sink.emit(
                measurement(session, id, &data, role == Some("compaction")),
                updated,
                i as i64,
            )?;
        }
    }
    Ok(())
}

fn table(db: &Connection, name: &str, fields: &[&str]) -> Result<bool> {
    let kind: Option<String> = db.query_row(
        "SELECT (SELECT type FROM pragma_table_list WHERE schema='main' AND name=?1)",
        [name],
        |row| row.get(0),
    )?;
    let Some(kind) = kind else { return Ok(false) };
    ensure!(kind == "table", "unexpected database object");
    for field in fields {
        let present: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1,'main') WHERE name=?2)",
                [name, field],
                |row| row.get(0),
            )
            .context("unsupported table")?;
        ensure!(present, "missing OpenCode field");
    }
    Ok(true)
}

fn measurement(session: &str, message: &str, data: &Value, compaction: bool) -> Option<Usage> {
    let created = data["time"]["created"].as_i64()?;
    if compaction {
        if !matches!(data["status"].as_str(), Some("completed" | "failed")) {
            return None;
        }
    } else if data["time"]["completed"].as_i64()? < created {
        return None;
    }
    let u = &data["tokens"];
    let tokens = [
        count(&u["input"])?,
        count(&u["output"])? + count(&u["reasoning"])?,
        count(&u["cache"]["read"])?,
        count(&u["cache"]["write"])?,
    ];
    let name = data["modelID"]
        .as_str()
        .or_else(|| data["model"].as_str())
        .or_else(|| data["model"]["id"].as_str());
    let mut row = event(
        "opencode",
        format!("opencode_session:{session}:{message}"),
        created / 1000,
        tokens,
        name,
    )?;
    if compaction && data["status"] == "failed" {
        row.metadata.as_mut()?.outcome = Some("failed".to_owned());
        row.success_count = Some(0);
    }
    Some(row)
}
