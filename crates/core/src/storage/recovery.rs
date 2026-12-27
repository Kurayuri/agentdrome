//! Validate a stopped copy with no side effects. Older hosts may not have
//! a running-operation journal. Only inspect it when present.
use super::*;
use crate::{Grants, registry};
use std::collections::BTreeSet;

impl Store {
    pub fn validate_recovery(db: &Connection, policy: &Grants) -> Result<BTreeSet<String>> {
        for (table, expected) in [
            ("kv", "k:TEXT:1:0,v:TEXT:0:1"),
            ("audit", "seq:INTEGER:1:0,entry:TEXT:0:1"),
            ("running", "operation:TEXT:1:0,entry:TEXT:0:1"),
        ] {
            let kind: Option<String> = db
                .query_row(
                    "SELECT type FROM sqlite_schema WHERE name=?1",
                    [table],
                    |row| row.get(0),
                )
                .optional()?;
            if kind.is_none() && table == "running" {
                continue;
            }
            ensure!(
                kind.as_deref() == Some("table"),
                "invalid host database table"
            );
            let schema:String=db.query_row(
                "SELECT group_concat(col,',') FROM (SELECT name || ':' || upper(type) || ':' || pk || ':' || [notnull] AS col
                FROM pragma_table_xinfo(?1) ORDER BY cid)",[table],|row|row.get(0))?;
            ensure!(schema == expected, "incompatible host database table");
            if table == "kv" {
                continue;
            }
            let sql = if table == "running" {
                "SELECT operation,entry FROM running"
            } else {
                "SELECT NULL,entry FROM audit"
            };
            let mut query = db.prepare(sql)?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let entry: Audit = serde_json::from_str(&row.get::<_, String>(1)?)?;
                if table == "running" {
                    let operation: String = row.get(0)?;
                    ensure!(
                        entry.operation.as_deref() == Some(operation.as_str())
                            && entry.status == "started",
                        "inconsistent pending operation"
                    );
                }
            }
        }
        let raw: Option<String> = db
            .query_row("SELECT v FROM kv WHERE k='registry'", [], |r| r.get(0))
            .optional()?;
        raw.map_or_else(
            || Ok(BTreeSet::new()),
            |data| registry::recovered_files(&data, policy),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_decodes_real_settings_and_never_repairs_a_journal() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open(&tmp.path().join("state"))?;
        let db = store.db()?;
        let policy = Grants::default().own("original", &["read", "save"]);
        for data in [
            r#"{"installed":{}}"#,
            r#"{"installed":{},"bindings":[],"disabled":[],"grants":[]}"#,
            r#"{"installed":{},"bindings":[{"plugin":"a","capability":"read"},{"plugin":"b","capability":"save"}],"disabled":[]}"#,
        ] {
            db.execute("INSERT OR REPLACE INTO kv VALUES('registry',?1)", [data])?;
            assert!(Store::validate_recovery(&db, &policy).is_err());
        }
        db.execute("DELETE FROM kv", [])?;
        db.execute("INSERT INTO running VALUES('pending','{}')", [])?;
        assert!(Store::validate_recovery(&db, &policy).is_err());
        assert_eq!(
            db.query_row("SELECT count(*) FROM running", [], |r| r.get::<_, usize>(0))?,
            1
        );
        db.execute("DROP TABLE running", [])?;
        db.pragma_update(None, "query_only", true)?;
        assert!(Store::validate_recovery(&db, &policy)?.is_empty());
        Ok(())
    }
}
