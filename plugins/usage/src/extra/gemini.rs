//! Legacy documents and append-only Gemini CLI message logs have the same
//! measurement fields. Replay updates and rewinds before publishing a page.
use super::{cache::Sink, count, event, files, key};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use rusqlite::{Connection, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn parse(path: &Path, sink: &mut Sink<'_>) -> Result<()> {
    let db = sink.db;
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS replay(
           pos INTEGER PRIMARY KEY, ref BLOB UNIQUE, payload TEXT, invalid INTEGER);
         DELETE FROM replay;",
    )?;
    let mut session = None;
    let mut apply = |v: Value| -> Result<()> {
        if let Some(target) = v.get("$rewindTo") {
            ensure!(
                v.get("$set").is_none() && v.get("id").is_none(),
                "ambiguous Gemini rewind"
            );
            let id = target
                .as_str()
                .filter(|s| !s.is_empty())
                .context("invalid Gemini anchor")?;
            let hash = Sha256::digest(id.as_bytes());
            // An unknown anchor could refer to a missing part of this log.
            // Treat the replay as incomplete instead of clearing the session.
            let removed = db.execute(
                "DELETE FROM replay WHERE pos >= (SELECT pos FROM replay WHERE ref=?1)",
                [hash.as_slice()],
            )?;
            ensure!(removed > 0, "missing Gemini rewind anchor");
        } else if v.get("id").is_some() {
            ensure!(v.get("$set").is_none(), "ambiguous Gemini message");
            upsert(db, session.as_deref(), &v)?;
        } else {
            let checkpoint = v.get("$set");
            let header = checkpoint.unwrap_or(&v);
            ensure!(header.is_object(), "invalid Gemini checkpoint");
            if let Some(value) = header.get("sessionId") {
                let id = value
                    .as_str()
                    .and_then(key)
                    .context("invalid Gemini session")?;
                ensure!(
                    session.as_deref().is_none_or(|old| old == id),
                    "changed Gemini session"
                );
                session = Some(id.to_owned());
            }
            if let Some(messages) = header.get("messages") {
                if checkpoint.is_some() {
                    db.execute("DELETE FROM replay", [])?;
                }
                for msg in messages.as_array().context("invalid Gemini messages")? {
                    upsert(db, session.as_deref(), msg)?;
                }
            } else {
                ensure!(
                    checkpoint.is_some() || header.get("sessionId").is_some(),
                    "unknown Gemini operation"
                );
            }
        }
        Ok(())
    };
    let append_only = path.extension().is_some_and(|s| s == "jsonl");
    if append_only {
        // A malformed operation might be a rewind. Never guess a replay.
        ensure!(files::lines(path, apply)?, "incomplete Gemini session");
    } else {
        apply(files::document(path)?)?;
    }
    ensure!(session.is_some(), "missing Gemini header");
    let mut stmt =
        db.prepare("SELECT payload, invalid FROM replay WHERE payload IS NOT NULL OR invalid=1")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(1)? {
            sink.deferred = true;
            continue;
        }
        let value: Usage = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
        let at = value.at;
        sink.emit(Some(value), i64::from(append_only), at)?;
    }
    db.execute("DELETE FROM replay", [])?;
    Ok(())
}

fn upsert(db: &Connection, session: Option<&str>, msg: &Value) -> Result<()> {
    let id = msg["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing message identifier")?;
    let hash = Sha256::digest(id.as_bytes());
    let kind = msg["type"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing message type")?;
    let measured = kind == "gemini";
    // Remember the position of non-Gemini messages as rewind anchors only.
    let data = measured.then(|| measurement(session?, id, msg)).flatten();
    let payload = data.as_ref().map(serde_json::to_string).transpose()?;
    // A partial update without a valid role must never turn an assistant
    // message into a rewind-only anchor (or the other way around).
    let changed = db.prepare_cached(
        "INSERT INTO replay(ref,payload,invalid) VALUES(?1,?2,?3)
        ON CONFLICT(ref) DO UPDATE SET payload=excluded.payload,invalid=excluded.invalid
        WHERE (payload IS NOT NULL OR invalid) = (excluded.payload IS NOT NULL OR excluded.invalid)",
    )?
    .execute(params![
        hash.as_slice(),
        payload,
        measured && data.is_none()
    ])?;
    ensure!(changed == 1, "changed Gemini message role");
    Ok(())
}

fn measurement(session: &str, id: &str, msg: &Value) -> Option<Usage> {
    let at = DateTime::parse_from_rfc3339(msg["timestamp"].as_str()?)
        .ok()?
        .timestamp();
    let id = format!("gemini_session:{session}:{}", key(id)?);
    let tokens = &msg["tokens"];
    let cached = count(&tokens["cached"])?;
    let fresh = count(&tokens["input"])?.checked_sub(cached)?;
    let output = count(&tokens["output"])? + count(&tokens["thoughts"])?;
    // The CLI format tracks cached reads and has no cache creation cost.
    if tokens
        .get("cacheWrite")
        .is_some_and(|n| n.as_u64() != Some(0))
    {
        return None;
    }
    event(
        "gemini",
        id,
        at,
        [fresh, output, cached, 0],
        msg["model"].as_str(),
    )
}
