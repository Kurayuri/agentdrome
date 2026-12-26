//! A legacy compaction detail may have embedded an upstream response ID.
//! Compare its complete key by digest on reads. Stored entries and v1 snapshot
//! digests are unchanged. Never synthesize identity from a token signature.
use super::*;

pub fn public_id(id: &str) -> String {
    agentdrome_metrics::observed::supplement_ref(id).unwrap_or_else(|| id.to_owned())
}

pub fn stored_id(db: &Connection, node: &str, app: &str, id: &str) -> Result<String> {
    let public = public_id(id);
    if !public.starts_with("codex_session:supplement-v2:") {
        return Ok(public);
    }
    let current = db
        .prepare_cached(
            "SELECT 1 FROM entries WHERE node=?1 AND kind='usage' AND app=?2 AND id=?3",
        )?
        .exists((node, app, &public))?;
    let mut matched = None;
    let mut stmt = db.prepare_cached(
        "SELECT id FROM entries WHERE node=?1 AND kind='usage' AND app=?2
         AND id GLOB 'codex_session:thread-v1:*:usage:*'",
    )?;
    let mut rows = stmt.query((node, app))?;
    while let Some(row) = rows.next()? {
        let legacy = row.get_ref(0)?.as_str()?;
        if legacy == id || public_id(legacy) == public {
            ensure!(
                !current && matched.is_none(),
                "ambiguous supplement history"
            );
            matched = Some(legacy.to_owned());
        }
    }
    Ok(matched.unwrap_or(public))
}
