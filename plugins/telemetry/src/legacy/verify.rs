//! Verify the accepted result independently of the reporting view. The small
//! SQLite temp index contains only transaction-local rowids and digests. It
//! can spill to disk without writing legacy identifiers or record contents.
use crate::ledger::{Entry, Metric, public_id};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

fn count(db: &Connection) -> Result<usize> {
    Ok(db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?)
}

pub(super) fn begin(db: &Connection) -> Result<usize> {
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS import_checks(
        rid INTEGER PRIMARY KEY, expected BLOB NOT NULL);
        DELETE FROM temp.import_checks;",
    )?;
    count(db)
}

fn digest(entry: &Entry) -> Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(entry)?).into())
}

pub(super) fn remember(
    db: &Connection,
    mut incoming: Entry,
    prior: Option<&Entry>,
    accepted: bool,
) -> Result<()> {
    let expected = if accepted {
        // A restored v1 row keeps its original key. A newly imported
        // supplement is written under the public key, as in Report::merge.
        if let Metric::Usage(u) = &mut incoming.metric {
            u.id = prior.map_or_else(|| public_id(&u.id), |old| old.key().3.to_owned());
            incoming.native_history = prior.is_some_and(Entry::native);
        }
        &incoming
    } else {
        prior.context("missing prior import record")?
    };
    let rid: i64 = db
        .prepare_cached("SELECT rowid FROM entries WHERE node=?1 AND kind=?2 AND app=?3 AND id=?4")?
        .query_row(expected.key(), |r| r.get(0))
        .context("imported record is missing")?;
    // A later duplicate or rejected conflict must never bless an earlier
    // unintended modification by reading it back as the new expectation.
    db.prepare_cached(
        "INSERT INTO temp.import_checks VALUES(?1,?2)
        ON CONFLICT(rid) DO UPDATE SET expected=excluded.expected WHERE ?3",
    )?
    .execute((rid, digest(expected)?, accepted))?;
    Ok(())
}

pub(super) fn finish(db: &Connection, previous: usize, inserted: usize) -> Result<usize> {
    ensure!(
        previous.checked_add(inserted) == Some(count(db)?),
        "ledger row count changed during import"
    );
    let mut verified = 0;
    {
        let mut check = db.prepare(
            "SELECT c.expected,e.* FROM temp.import_checks AS c
            LEFT JOIN entries AS e ON e.rowid=c.rid",
        )?;
        let mut rows = check.query([])?;
        while let Some(row) = rows.next()? {
            let actual = Entry::readback(row).context("invalid ledger readback after import")?;
            ensure!(
                row.get_ref(0)?.as_blob()? == digest(&actual)?,
                "ledger readback differs from accepted import"
            );
            verified += 1;
        }
    }
    db.execute_batch("DROP TABLE temp.import_checks")?;
    Ok(verified)
}
