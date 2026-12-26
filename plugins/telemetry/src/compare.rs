//! Private, read-only evidence for cutover and staging. No original measurements
//! are sent across plugin boundaries. A second pass checks the reverse direction.
use crate::ledger::{Metric, lookup, replayed, stamp, stored_id};
use agentdrome_metrics::{Usage, money};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};

pub fn compare(db: &Connection, node: &str, app: &str, mut input: Value) -> Result<Value> {
    ensure!(!app.is_empty(), "invalid comparison target");
    if let Some(bounds) = input.get("coverage") {
        let (start, end): (i64, i64) = serde_json::from_value(bounds.clone())?;
        ensure!(start >= 0 && end >= start, "invalid comparison window");
        // A collector must still recognize compacted and purged IDs, even
        // after a more authoritative source has replaced a native reading.
        // Legacy-only imports and gateway measurements are not its inventory.
        crate::retention::require_coverage(db)?;
        let count: u64 = db.query_row(
            "SELECT count(*) FROM entries WHERE node=?1 AND app=?2 AND at BETWEEN ?3 AND ?4 AND (
                (kind='usage' AND origin<>'gateway' AND until IS NULL AND
                    (rank=0 OR json_type(body,'$.native_history')='true'))
                OR (kind='retired' AND origin='retained_sessions'
                    AND json_type(body,'$.metric.retired.native')='true'))",
            (node, app, start, end),
            |row| row.get(0),
        )?;
        return Ok(json!({"snapshot":stamp(db)?,"native":count}));
    }
    let rows: Vec<Usage> = serde_json::from_value(input["records"].take())?;
    ensure!(rows.len() <= 500, "invalid comparison target");
    let (mut new, mut conflicts, mut higher, mut prices, mut native) = (0, 0, 0, 0, 0);
    let mut matches = vec![];
    for (index, row) in rows.into_iter().enumerate() {
        row.validate()?;
        ensure!(
            row.app == app && row.end.is_none() && row.source != "gateway",
            "invalid usage"
        );
        if let Some(marker) = crate::retention::prior(db, node, app, &row.id)? {
            // A rescan must not re-publish an explicitly retired local ID.
            native += i32::from(marker.native());
            matches.push(index);
            continue;
        }
        let id = stored_id(db, node, app, &row.id)?;
        let Some(prior) = lookup(db, (node, "usage", app, &id))? else {
            new += 1;
            continue;
        };
        if !replayed(&prior, &row) {
            conflicts += 1;
            continue;
        }
        native += i32::from(prior.native());
        let Metric::Usage(old) = prior.metric else {
            anyhow::bail!("invalid record type")
        };
        matches.push(index);
        higher += i32::from(old.revision > row.revision);
        prices += i32::from(
            old.cost_usd.as_deref().map(money).transpose()?
                != row.cost_usd.as_deref().map(money).transpose()?,
        );
    }
    Ok(
        json!({"snapshot":stamp(db)?,"new":new,"conflicts":conflicts,"unchanged":matches.len(),
        "replayed":matches,"native_matches":native,"higher_revisions":higher,"price_differences":prices}),
    )
}
