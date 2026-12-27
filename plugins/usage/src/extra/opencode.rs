//! Read a consistent OpenCode SQLite snapshot. The input and collector
//! databases are separate connections and are never attached to one another.
use super::{cache::Sink, count, event, files, key};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, limits::Limit};
use serde_json::Value;
use std::{fs, io::ErrorKind, path::Path, time::Duration};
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
    db.busy_timeout(Duration::from_millis(100))?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (4 * files::MAX_LINE) as i32);
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN;")?;
    let mut available = [false; 2];
    for (i, (sessions, messages)) in LAYOUTS.iter().enumerate() {
        let fields: &[&str] = if i == 0 {
            &["id", "session_id", "time_updated", "data"]
        } else {
            &["id", "session_id", "time_updated", "data", "type"]
        };
        match (
            table(&db, sessions, &["id"])?,
            table(&db, messages, fields)?,
        ) {
            (Table::Ready, Table::Ready) => available[i] = true,
            (Table::Absent, Table::Absent) => (),
            // An incomplete migration cannot invalidate the independent layout.
            _ => sink.deferred = true,
        }
    }
    ensure!(available.iter().any(|v| *v), "unsupported OpenCode layout");
    for (i, ready) in available.iter().enumerate() {
        if !ready {
            continue;
        }
        let sql = candidate_query(i, available[1 - i]);
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let session = row.get_ref(0)?.as_str().ok().and_then(key);
            let id = row.get_ref(1)?.as_str().ok().and_then(key);
            let updated = row.get_ref(2)?.as_i64().ok();
            let (Some(session), Some(id), Some(updated)) = (session, id, updated) else {
                sink.deferred = true;
                continue;
            };
            let role = row.get_ref(3)?.as_str().ok();
            if i == 1 && !matches!(role, Some("assistant" | "compaction")) {
                sink.deferred |= !matches!(role, Some("user" | "system" | "tool"));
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
                sink.deferred |= !matches!(data["role"].as_str(), Some("user" | "system" | "tool"));
                continue;
            }
            sink.emit(
                measurement(session, id, &data, role == Some("compaction")),
                updated,
                i as i64,
            )?;
        }
    }
    Ok(())
}

const LAYOUTS: [(&str, &str); 2] = [("session", "message"), ("session_v2", "session_message")];

/// Keep invalid keys and missing parents visible as deferred observations,
/// but never let them decide which copy of a valid measurement wins.
fn candidate_query(i: usize, other_available: bool) -> String {
    let (sessions, messages) = LAYOUTS[i];
    let kind = if i == 1 {
        "CASE WHEN octet_length(type)<=120 THEN type END"
    } else {
        "NULL"
    };
    // SQLite can read a column's octet length from the record header
    // without materializing a multi-megabyte message into the VM.
    let max = files::MAX_LINE;
    let mut sql = format!(
        "WITH candidates AS (
            SELECT CASE WHEN typeof(session_id)='text' AND octet_length(session_id)<=120 THEN session_id END AS sid,
                   CASE WHEN typeof(id)='text' AND octet_length(id)<=120 THEN id END AS mid,
                   CASE WHEN typeof(time_updated)='integer' AND time_updated>=0 THEN time_updated END AS clock,
                   {kind} AS role, CASE WHEN octet_length(data)<={max} THEN data END AS body
              FROM {messages})
        SELECT CASE WHEN s.id IS NOT NULL THEN m.sid END, m.mid, m.clock, m.role, m.body
        FROM candidates m
        LEFT JOIN {sessions} s ON typeof(s.id)='text' AND octet_length(s.id)<=120
            AND s.id=m.sid COLLATE BINARY"
    );
    if other_available {
        // A message only competes if its *own* layout has a matching parent.
        // Require a usable integer clock before SQLite can compare ranks:
        // text and blobs would otherwise sort after every integer. Decide
        // before parsing the payload so a newer draft still blocks old data.
        let (parents, other) = LAYOUTS[1 - i];
        let newer = if i == 1 { ">" } else { ">=" };
        sql.push_str(&format!(
            "
            LEFT JOIN {other} n ON typeof(n.id)='text' AND octet_length(n.id)<=120
                AND typeof(n.session_id)='text' AND octet_length(n.session_id)<=120
                AND typeof(n.time_updated)='integer' AND n.time_updated>=0
                AND n.session_id=m.sid COLLATE BINARY AND n.id=m.mid COLLATE BINARY
                AND n.time_updated {newer} m.clock
            LEFT JOIN {parents} p ON typeof(p.id)='text' AND octet_length(p.id)<=120
                AND p.id=n.session_id COLLATE BINARY
            WHERE p.id IS NULL OR s.id IS NULL"
        ));
    }
    sql
}

enum Table {
    Absent,
    Unsupported,
    Ready,
}

fn table(db: &Connection, name: &str, fields: &[&str]) -> Result<Table> {
    let kind: Option<String> = db.query_row(
        "SELECT (SELECT type FROM pragma_table_list WHERE schema='main' AND name=?1)",
        [name],
        |row| row.get(0),
    )?;
    let Some(kind) = kind else {
        return Ok(Table::Absent);
    };
    if kind != "table" {
        return Ok(Table::Unsupported);
    }
    for field in fields {
        let present: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1,'main') WHERE name=?2)",
                [name, field],
                |row| row.get(0),
            )
            .context("unsupported table")?;
        if !present {
            return Ok(Table::Unsupported);
        }
    }
    Ok(Table::Ready)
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

#[cfg(test)]
mod tests;
