//! Remember which IDs an incomplete input can still dispute, without turning
//! unobserved copies into candidates. A stronger observation can still win.
use anyhow::Result;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS extra_gaps(
            file TEXT, id TEXT, priority INTEGER, updated INTEGER,
            conflict INTEGER, PRIMARY KEY(file,id)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS extra_gap_keys ON extra_gaps(id,priority,updated);
         CREATE TABLE IF NOT EXISTS extra_paths(
            file TEXT PRIMARY KEY, ancestors TEXT) WITHOUT ROWID;
         CREATE TEMP TABLE unavailable(key TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TEMP TABLE replaced(file TEXT PRIMARY KEY, successor TEXT) WITHOUT ROWID;",
    )?;
    Ok(())
}

pub(super) fn key(path: &Path) -> String {
    format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()))
}

pub(super) fn unavailable(db: &Connection, path: &Path) -> Result<()> {
    db.prepare_cached("INSERT OR IGNORE INTO unavailable VALUES(?1)")?
        .execute([key(path)])?;
    Ok(())
}

pub(super) fn replaced(db: &Connection, old: &Path, new: &Path) -> Result<()> {
    db.prepare_cached("INSERT OR IGNORE INTO replaced VALUES(?1,?2)")?
        .execute([key(old), key(new)])?;
    Ok(())
}

/// Preserve the strongest rank through consecutive incomplete scans. Only
/// keys and ranks go into the gap table. Published journal rows stay intact.
pub(super) fn withdraw(db: &Connection, file: &str) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO extra_gaps(file,id,priority,updated,conflict)
         SELECT file,id,priority,updated,conflict FROM extra_items WHERE file=?1
         ON CONFLICT(file,id) DO UPDATE SET
            priority=excluded.priority, updated=excluded.updated, conflict=excluded.conflict
         WHERE (excluded.priority,excluded.updated,excluded.conflict)>(priority,updated,conflict)",
    )?
    .execute([file])?;
    db.prepare_cached(
        "INSERT OR IGNORE INTO extra_pending SELECT id FROM extra_gaps WHERE file=?1",
    )?
    .execute([file])?;
    db.prepare_cached("DELETE FROM extra_items WHERE file=?1")?
        .execute([file])?;
    Ok(())
}

pub(super) fn scanned(
    db: &Connection,
    file: &str,
    path: &Path,
    home: &Path,
    partial: bool,
) -> Result<()> {
    // A torn tail can contain the other half of a prior same-file conflict.
    // Require a complete scan or strictly stronger evidence in that case.
    db.prepare_cached(
        "DELETE FROM extra_gaps AS g WHERE g.file=?1 AND (
            NOT ?2 OR EXISTS(SELECT 1 FROM extra_items a WHERE a.file=g.file AND a.id=g.id
              AND (a.priority,a.updated,0)>=(g.priority,g.updated,g.conflict)))",
    )?
    .execute(params![file, partial])?;
    // Only hash ancestors inside the known layout. A failure in one subtree
    // must not hide a confirmed deletion in another.
    let ancestors: Vec<_> = path
        .ancestors()
        .skip(1)
        .take_while(|p| *p != home)
        .map(key)
        .collect();
    db.prepare_cached("INSERT OR IGNORE INTO extra_paths VALUES(?1,?2)")?
        .execute(params![file, serde_json::to_string(&ancestors)?])?;
    Ok(())
}

pub(super) fn reconcile(db: &Connection) -> Result<usize> {
    let count: usize = db.query_row("SELECT count(*) FROM unavailable", [], |r| r.get(0))?;
    // A partial JSONL successor does not establish that an old Gemini copy
    // disappeared. Charge the gap to the successor's existing diagnostic.
    let suspended = db.execute(
        "INSERT OR IGNORE INTO unavailable SELECT file FROM replaced
          WHERE successor IN (SELECT key FROM unavailable)
             OR successor IN (SELECT file FROM extra_files WHERE deferred=1
                                  AND file IN (SELECT file FROM seen))",
        [],
    )?;
    if count > 0 || suspended > 0 {
        // Pre-upgrade files have no ancestor index until their first rescan.
        // An incomplete inventory cannot prove those files were removed.
        db.execute_batch(
            "CREATE TEMP TABLE held AS
             SELECT f.file, f.stamp<>'' AS active FROM extra_files f LEFT JOIN extra_paths p USING(file)
              WHERE f.file NOT IN (SELECT file FROM seen) AND (
                  p.file IS NULL OR f.file IN (SELECT key FROM unavailable)
                  OR EXISTS(SELECT 1 FROM json_each(p.ancestors) a
                       WHERE a.value IN (SELECT key FROM unavailable)));",
        )?;
        let mut files = db.prepare("SELECT file FROM held WHERE active")?;
        for file in files.query_map([], |row| row.get::<_, String>(0))? {
            withdraw(db, &file?)?;
        }
        // A previously valid stamp must not suppress a retry after failure.
        db.execute_batch(
            "UPDATE extra_files SET stamp='',deferred=0 WHERE file IN (SELECT file FROM held WHERE active);
             INSERT INTO seen SELECT file FROM held;",
        )?;
    }
    if db.execute(
        "DELETE FROM extra_files WHERE file NOT IN (SELECT file FROM seen)",
        [],
    )? > 0
    {
        db.execute_batch(
            "INSERT OR IGNORE INTO extra_pending SELECT id FROM extra_items
                WHERE file NOT IN (SELECT file FROM seen);
             INSERT OR IGNORE INTO extra_pending SELECT id FROM extra_gaps
                WHERE file NOT IN (SELECT file FROM seen);
             DELETE FROM extra_items WHERE file NOT IN (SELECT file FROM seen);
             DELETE FROM extra_gaps WHERE file NOT IN (SELECT file FROM seen);
             DELETE FROM extra_paths WHERE file NOT IN (SELECT file FROM seen);",
        )?;
    }
    Ok(count)
}
