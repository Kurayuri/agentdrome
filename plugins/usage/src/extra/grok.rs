//! Grok reports one aggregate per model. A changed set of models is ambiguous:
//! treating the second completion as a delta can double bill a whole prompt.
use super::{cache::Sink, count, event, files, key, lines::timestamp, model};
use agentdrome_metrics::Usage;
use anyhow::{Context, Result};
use rusqlite::{Connection, Statement, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS grok_sets(
            file TEXT, turn TEXT, members BLOB NOT NULL, PRIMARY KEY(file,turn)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS grok_turn ON grok_sets(turn);",
    )?;
    Ok(())
}

pub(super) fn parse(path: &Path, sink: &mut Sink<'_>) -> Result<()> {
    let session = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .and_then(key)
        .context("invalid Grok session")?;
    schema(sink.db)?;
    sink.db
        .execute("DELETE FROM grok_sets WHERE file=?1", [sink.file])?;
    let complete = files::lines(path, |value| {
        let update = &value["params"]["update"];
        if value["method"] != "_x.ai/session/update" || update["sessionUpdate"] != "turn_completed"
        {
            return Ok(());
        }
        // Do not synthesize a top-level total or publish a subset of a turn.
        let Some((turn, at, rows)) = snapshot(session, &value) else {
            sink.deferred = true;
            return Ok(());
        };
        let mut hash = Sha256::new();
        for row in rows {
            hash.update(row.id.as_bytes());
            hash.update([0]);
            sink.emit(Some(row), 0, at)?;
        }
        // The empty signature means that this file contains incompatible
        // completions. Keep that evidence until the file itself is repaired.
        sink.db
            .prepare_cached(
                "INSERT INTO grok_sets VALUES(?1,?2,?3) ON CONFLICT(file,turn) DO UPDATE SET
             members=x'' WHERE members<>excluded.members",
            )?
            .execute(params![sink.file, turn, hash.finalize().as_slice()])?;
        Ok(())
    })?;
    sink.deferred |= !complete;
    Ok(())
}

fn snapshot(session: &str, value: &Value) -> Option<(String, i64, Vec<Usage>)> {
    let update = &value["params"]["update"];
    let prompt = key(update["prompt_id"].as_str()?)?;
    let turn = format!("grok_session:{session}:{prompt}");
    let at = timestamp(&value["timestamp"])?;
    let models = update["usage"]["modelUsage"]
        .as_object()
        .filter(|m| !m.is_empty())?;
    let mut rows: Vec<_> = models
        .iter()
        .map(|(name, data)| measurement(&turn, name, data, at))
        .collect::<Option<_>>()?;
    rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Some((turn, at, rows))
}

/// Re-evaluate all models for the changed prompts, including untouched copies
/// when an incompatible archive disappears. SQL ranges use the third colon:
/// session and prompt cannot contain it, but a model name can.
pub(super) fn expand(db: &Connection) -> Result<()> {
    schema(db)?;
    db.execute_batch(
        "DELETE FROM grok_sets WHERE file NOT IN (SELECT file FROM extra_files);
         CREATE TEMP TABLE changed_turns(turn TEXT PRIMARY KEY) WITHOUT ROWID;",
    )?;
    let mut pending = db.prepare("SELECT id FROM extra_pending")?;
    let mut rows = pending.query([])?;
    let mut mark = db.prepare("INSERT OR IGNORE INTO changed_turns VALUES(?1)")?;
    while let Some(row) = rows.next()? {
        let id = row.get_ref(0)?.as_str()?;
        if let Some((end, _)) = id.match_indices(':').nth(2) {
            mark.execute([&id[..end]])?;
        }
    }
    db.execute_batch(
        "INSERT OR IGNORE INTO extra_pending
         SELECT i.id FROM changed_turns c CROSS JOIN extra_items i
          WHERE i.id >= c.turn || ':' AND i.id < c.turn || ';';",
    )?;
    Ok(())
}

fn signature(statement: &mut Statement<'_>, range: [&String; 2]) -> Result<Option<[u8; 32]>> {
    let mut rows = statement.query(range)?;
    let mut hash = Sha256::new();
    let mut found = false;
    while let Some(row) = rows.next()? {
        found = true;
        hash.update(row.get_ref(0)?.as_bytes()?);
        hash.update([0]);
    }
    Ok(found.then(|| hash.finalize().into()))
}

/// Verify that the models that survived ranking still form one complete turn.
/// Also check the journal: an already published model cannot be retracted or
/// re-attributed just because the file was rewritten or an archive disappeared.
pub(super) fn reconcile(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE INDEX winners_id ON winners(id)")?;
    let mut sets = db.prepare(
        "SELECT turn,min(members),max(members)
         FROM changed_turns JOIN grok_sets USING(turn) GROUP BY turn",
    )?;
    let mut turns = sets.query([])?;
    let mut previous = db.prepare("SELECT id FROM metering WHERE id>=?1 AND id<?2 ORDER BY id")?;
    let mut candidates =
        db.prepare("SELECT id FROM winners WHERE id>=?1 AND id<?2 AND NOT conflict ORDER BY id")?;
    // A damaged copy may represent a different model altogether. Per-ID
    // ranking alone cannot see this when the two model sets are disjoint.
    let mut absent = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM extra_gaps g WHERE g.id>=?1 AND g.id<?2
             AND NOT EXISTS (SELECT 1 FROM extra_items i WHERE i.id=g.id))",
    )?;
    let mut hold = db.prepare("UPDATE winners SET conflict=1 WHERE id>=?1 AND id<?2")?;
    while let Some(row) = turns.next()? {
        let turn = row.get_ref(0)?.as_str()?;
        let range = [&format!("{turn}:"), &format!("{turn};")];
        let expected = row.get_ref(1)?.as_blob()?;
        let inconsistent = expected.is_empty()
            || expected != row.get_ref(2)?.as_blob()?
            || absent.query_row(range, |r| r.get::<_, bool>(0))?
            || signature(&mut previous, range)?.is_some_and(|ids| ids != expected)
            || signature(&mut candidates, range)?.is_some_and(|ids| ids != expected);
        if !inconsistent {
            continue;
        }
        if hold.execute(range)? == 0 {
            // Even if the surviving copies rank below the previous
            // observation, a changed membership is worth reporting.
            db.prepare_cached(
                "INSERT OR IGNORE INTO extra_conflicts
                 SELECT id FROM extra_items WHERE id>=?1 AND id<?2",
            )?
            .execute(range)?;
        }
    }
    Ok(())
}

fn measurement(turn: &str, name: &str, u: &Value, stamp: i64) -> Option<Usage> {
    // One completed prompt's total per model, not a delta or one request
    // per loop. Reasoning is already part of output. No cache creation
    // dimension exists in this format.
    let name = model(name)?;
    let id = format!("{turn}:{name}");
    let cached = count(&u["cachedReadTokens"])?;
    let fresh = count(&u["inputTokens"])?.checked_sub(cached)?;
    let output = count(&u["outputTokens"])?;
    if u.get("cachedWriteTokens")
        .is_some_and(|n| n.as_u64() != Some(0))
        || u.get("reasoningTokens")
            .is_some_and(|n| !matches!(count(n),Some(r) if r <= output))
    {
        return None;
    }
    let mut row = event(
        "grokbuild",
        id,
        stamp / 1000,
        [fresh, output, cached, 0],
        Some(&name),
    )?;
    row.provider = "_grok_session".into();
    row.source = "grok_session".into();
    Some(row)
}
