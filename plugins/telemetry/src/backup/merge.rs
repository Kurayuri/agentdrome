//! Plan a sorted union without materializing the full ledger in memory.
//! Re-read the entire ledger before commit to catch changes to old rows too.
use super::format::{self, Archive};
use crate::ledger::{self, Entry, Metric};
use crate::retention;
use anyhow::{Result, ensure};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::fs::File;

#[derive(Default)]
pub(super) struct Plan {
    pub inserted: u64,
    pub duplicates: u64,
    pub conflicts: u64,
    pub merged_sha256: String,
}

fn previous(db: &Connection, row: &Entry) -> Result<Option<Entry>> {
    let (node, kind, app, id) = row.key();
    if let Metric::Usage(u) = &row.metric
        && row.rank < retention::RANK
    {
        if let Some(retired) = retention::prior(db, node, app, id)? {
            return Ok(Some(retired));
        }
        retention::check_overlap(db, node, u)?;
    }
    if kind == "usage" && id.starts_with("codex_session:") {
        let id = ledger::stored_id(db, node, app, id)?;
        ledger::lookup(db, (node, kind, app, &id))
    } else {
        ledger::lookup(db, row.key())
    }
}

fn identical(mut incoming: Entry, prior: Entry) -> bool {
    // Only the historical/public spelling of a supplement ID may differ.
    // Prices, revisions, ranks, metadata and quota samples must all agree.
    if let (Metric::Usage(new), Metric::Usage(old)) = (&mut incoming.metric, &prior.metric)
        && ledger::public_id(&new.id) == ledger::public_id(&old.id)
    {
        new.id.clone_from(&old.id);
    }
    incoming == prior
}

pub(super) fn preview(db: &Connection, file: &mut File) -> Result<(Archive, Plan)> {
    let mut plan = Plan::default();
    let mut stmt = format::query(db)?;
    let mut rows = stmt.query([])?;
    let mut current = format::next(&mut rows)?;
    let mut hash = Sha256::new();
    let archive = format::read(file, |incoming| {
        if let Some(prior) = previous(db, &incoming)? {
            if identical(incoming, prior) {
                plan.duplicates += 1;
            } else {
                plan.conflicts += 1;
            }
            return Ok(());
        }
        // Merging previously unseen markers into a populated source could
        // remove an existing request or add its cost twice. A clean ledger
        // or unrelated source can safely receive a full archived set.
        if matches!(incoming.metric, Metric::Retired(_))
            && db
                .prepare_cached("SELECT 1 FROM entries WHERE node=?1 AND app=?2 AND kind='usage'")?
                .exists((&incoming.node, incoming.key().2))?
        {
            plan.conflicts += 1;
            return Ok(());
        }
        while let Some(old) = &current
            && old.key() < incoming.key()
        {
            hash.update(format::encoded(old)?);
            current = format::next(&mut rows)?;
        }
        hash.update(format::encoded(&incoming)?);
        plan.inserted += 1;
        Ok(())
    })?;
    while let Some(old) = current {
        hash.update(format::encoded(&old)?);
        current = format::next(&mut rows)?;
    }
    plan.merged_sha256 = format!("{:x}", hash.finalize());
    Ok((archive, plan))
}

pub(super) fn apply(db: &Connection, file: &mut File, original: Archive, plan: Plan) -> Result<()> {
    ensure!(
        plan.conflicts == 0,
        "recovery would conflict with existing records"
    );
    let mut inserted = 0;
    let archive = format::read(file, |incoming| {
        if let Some(prior) = previous(db, &incoming)? {
            ensure!(identical(incoming, prior), "recovery conflict");
        } else {
            incoming.write(db)?;
            inserted += 1;
        }
        Ok(())
    })?;
    ensure!(
        archive == original && inserted == plan.inserted,
        "backup or ledger changed"
    );
    retention::verify(db)?;
    if inserted > 0 {
        ledger::bump(db)?;
    }
    let mut stmt = format::query(db)?;
    let mut rows = stmt.query([])?;
    let mut hash = Sha256::new();
    while let Some(row) = format::next(&mut rows)? {
        hash.update(format::encoded(&row)?);
    }
    ensure!(
        format!("{:x}", hash.finalize()) == plan.merged_sha256,
        "ledger readback differs from preview"
    );
    Ok(())
}
