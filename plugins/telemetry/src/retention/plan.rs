//! Keep a bounded selection of row IDs and marker digests. No original
//! requests are buffered. Apply rebuilds it under an immediate transaction.
use super::{Channel, MAX_GROUPS, MAX_ROWS, Marker, Mode, RANK, SELECTED, Scope, rollup, verify};
use crate::ledger::{self, Entry, Metric};
use agentdrome_metrics::Total;
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) struct Plan {
    remove: Vec<i64>,
    markers: Vec<(Marker, usize)>,
    pub(super) rollups: Vec<Entry>,
    pub(super) reason: &'static str,
    pub(super) hash: Sha256,
}

impl Plan {
    pub(super) fn build(
        db: &Connection,
        scope: &Scope,
        details: usize,
        days: usize,
    ) -> Result<Self> {
        let mut out = Self {
            remove: Vec::new(),
            markers: Vec::new(),
            rollups: Vec::new(),
            reason: scope.guard(db)?,
            hash: Sha256::new(),
        };
        let compact = scope.mode == Mode::Compact;
        let selected = details + if compact { 0 } else { days };
        if out.reason.is_empty() {
            if selected == 0 {
                out.reason = "no_matches";
            } else if selected > MAX_ROWS {
                out.reason = "too_many_rows";
            }
        }
        if !out.reason.is_empty() {
            return Ok(out);
        }
        // Order the members by their retained keys, not their original
        // spelling. Recovery can reconstruct this order after the purge.
        let mut query = db.prepare(&format!(
            "SELECT rowid,* {SELECTED} ORDER BY retirement_id_v1(id),id"
        ))?;
        let mut rows = query.query(params![
            scope.node,
            scope.app,
            scope.from,
            scope.to,
            scope.channel == Channel::Gateway
        ])?;
        let mut seen = BTreeSet::new();
        let mut groups = rollup::Groups::default();
        let mut selected_totals = Total::default();
        while let Some(row) = rows.next()? {
            let entry = Entry::readback(row)?;
            let native = entry.native();
            let Metric::Usage(u) = entry.metric else {
                anyhow::bail!("not a usage row")
            };
            out.hash.update(row.get_ref("body")?.as_str()?);
            if u.end.is_some() {
                ensure!(entry.rank == RANK, "cannot retire an imported daily total");
                if compact {
                    continue;
                }
            } else {
                let marker = Marker::new(&u, scope.channel, native);
                if !seen.insert(marker.id.clone())
                    || ledger::stored_id(db, &scope.node, &scope.app, &u.id).is_err()
                    || ledger::lookup(db, (&scope.node, "retired", &scope.app, &marker.id))?
                        .is_some()
                {
                    out.reason = "ambiguous_identity";
                    return Ok(out);
                }
                let group = if compact {
                    selected_totals.add(&u)?;
                    groups.add(&u, scope.channel, &marker.id)?
                } else {
                    0
                };
                if groups.len() > MAX_GROUPS {
                    out.reason = "too_many_groups";
                    return Ok(out);
                }
                out.markers.push((marker, group));
            }
            out.remove.push(row.get(0)?);
        }
        ensure!(
            out.remove.len() == selected,
            "maintenance selection changed"
        );
        if compact && groups.len() >= details {
            out.reason = "no_reduction";
            return Ok(out);
        }
        out.rollups = groups.finish(&scope.node)?;
        let mut retained_totals = Total::default();
        for entry in &out.rollups {
            if let Metric::Usage(row) = &entry.metric {
                retained_totals.add(row)?;
            }
        }
        ensure!(
            retained_totals.value() == selected_totals.value(),
            "daily aggregation changed usage"
        );
        Ok(out)
    }

    pub(super) fn execute(&mut self, db: &Connection, scope: &Scope) -> Result<()> {
        let changes =
            || -> Result<usize> { Ok(db.query_row("SELECT total_changes()", [], |r| r.get(0))?) };
        let mut expected = changes()?;
        for id in &self.remove {
            ensure!(
                db.prepare_cached("DELETE FROM entries WHERE rowid=?1 AND kind='usage'")?
                    .execute([id])?
                    == 1,
                "retirement target disappeared"
            );
            expected += 1;
        }
        if scope.mode == Mode::Purge {
            // Rollups are now gone, but the original IDs stay retired.
            expected += db.execute(
                "UPDATE entries SET body=json_remove(body,'$.metric.retired.rollup')
                 WHERE node=?1 AND app=?2 AND kind='retired' AND origin=?3
                 AND at>=?4 AND at<?5 AND json_extract(body,'$.metric.retired.rollup') IS NOT NULL",
                params![
                    scope.node,
                    scope.app,
                    scope.channel.marker_origin(),
                    scope.from,
                    scope.to
                ],
            )?;
        }
        for entry in &self.rollups {
            ensure!(
                ledger::lookup(db, entry.key())?.is_none(),
                "daily identity already exists"
            );
            write_checked(db, entry)?;
            expected += 1;
        }
        for (mut marker, index) in self.markers.drain(..) {
            if scope.mode == Mode::Compact {
                marker.rollup = Some(self.rollups[index].key().3.to_owned());
            }
            write_checked(
                db,
                &Entry {
                    node: scope.node.clone(),
                    rank: RANK,
                    native_history: false,
                    metric: Metric::Retired(Box::new(marker)),
                },
            )?;
            expected += 1;
        }
        verify(db)?;
        ledger::bump(db)?;
        ensure!(
            changes()? == expected + 1,
            "unexpected ledger writes during maintenance"
        );
        Ok(())
    }
}

fn write_checked(db: &Connection, entry: &Entry) -> Result<()> {
    entry.validate()?;
    entry.write(db)?;
    let mut stmt =
        db.prepare_cached("SELECT * FROM entries WHERE node=?1 AND kind=?2 AND app=?3 AND id=?4")?;
    let mut rows = stmt.query(entry.key())?;
    let Some(row) = rows.next()? else {
        anyhow::bail!("missing maintenance row")
    };
    ensure!(
        &Entry::readback(row)? == entry,
        "maintenance readback failed"
    );
    Ok(())
}
