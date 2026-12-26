use crate::extra::collect;
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use tempfile::{TempDir, tempdir};

struct Fixture {
    home: TempDir,
    db: Connection,
}

impl Fixture {
    fn new() -> Self {
        let home = tempdir().unwrap();
        let dir = home.path().join(".local/share/opencode");
        fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join("opencode.db")).unwrap();
        // NOCASE and untyped columns make accidental SQLite coercion visible.
        db.execute_batch(
            "CREATE TABLE session(id COLLATE NOCASE);
             CREATE TABLE session_v2(id COLLATE NOCASE);
             CREATE TABLE message(id,session_id,time_updated,data);
             CREATE TABLE session_message(id,session_id,time_updated,data,type);
             INSERT INTO session VALUES ('s');
             INSERT INTO session_v2 VALUES ('s');",
        )
        .unwrap();
        for (table, extra, out) in [("message", "", 21), ("session_message", ",'assistant'", 27)] {
            let data = json!({"role":"assistant","time":{"created":1704067200123i64,"completed":1704067200150i64},
                "tokens":{"input":12,"output":out,"reasoning":0,"cache":{"read":5,"write":6}},
                "content":"never-export"});
            db.execute(
                &format!("INSERT INTO {table} VALUES ('m','s',1,?{extra})"),
                [data.to_string()],
            )
            .unwrap();
        }
        Self { home, db }
    }

    fn check(&self, sql: &str, expected: &[(&str, u64)], partial: bool) {
        self.db.execute_batch(sql).unwrap();
        let call = serde_json::from_value(
            json!({"node":"fixture","app":"opencode","instance":"default",
            "capability":"usage.collect","phase":"query","input":{}}),
        )
        .unwrap();
        let page = collect(
            &self.home.path().join("cache"),
            self.home.path(),
            &call,
            &["opencode"],
        )
        .unwrap();
        assert!(!page.to_string().contains("never-export"));
        let values = page["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["id"].as_str().unwrap(), r["output"].as_u64().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(values, expected, "{sql}");
        assert_eq!(page["deferred"], u32::from(partial), "{sql}");
    }
}

const V1: &[(&str, u64)] = &[("opencode_session:s:m", 21)];
const V2: &[(&str, u64)] = &[("opencode_session:s:m", 27)];

#[test]
fn a_newer_or_tied_orphan_cannot_suppress_the_other_layout() {
    for (parent, messages, expected) in [
        ("session", "message", V2),
        ("session_v2", "session_message", V1),
    ] {
        for clock in [1, 2] {
            Fixture::new().check(
                &format!(
                    "DELETE FROM {parent};
                 INSERT INTO {parent} VALUES ('S'),(NULL),(X'73');
                 UPDATE {messages} SET time_updated={clock}"
                ),
                expected,
                true,
            );
        }
    }
}

#[test]
fn an_invalid_clock_is_never_a_newer_copy() {
    for clock in ["'invalid'", "X'31'", "1.5", "NULL", "-1"] {
        Fixture::new().check(
            &format!("UPDATE session_message SET time_updated={clock}"),
            V1,
            true,
        );
        Fixture::new().check(
            &format!("UPDATE message SET time_updated={clock}"),
            V2,
            true,
        );
    }
}

#[test]
fn a_ranked_but_unreadable_winner_prevents_resurrecting_stale_measurements() {
    for edit in [
        "data='not-json'",
        "type=NULL",
        "type='unknown'",
        "type=zeroblob(10000000)",
        "data=json_set(data,'$.tokens.input',-1)",
        "data=json_remove(data,'$.tokens.output')",
    ] {
        Fixture::new().check(
            &format!(
                "INSERT INTO message SELECT 'valid',session_id,time_updated,data FROM message;
             UPDATE session_message SET {edit}"
            ),
            &[("opencode_session:s:valid", 21)],
            true,
        );
    }
    Fixture::new().check("UPDATE session_message SET type='user'", &[], false);
    Fixture::new().check("UPDATE message SET time_updated=2, data='null'", &[], true);
}

#[test]
fn broken_layouts_are_isolated_but_an_absent_layout_is_normal() {
    for (parent, messages, expected) in [
        ("session", "message", V2),
        ("session_v2", "session_message", V1),
    ] {
        for table in [parent, messages] {
            Fixture::new().check(&format!("DROP TABLE {table}"), expected, true);
            Fixture::new().check(
                &format!("ALTER TABLE {table} RENAME COLUMN id TO missing"),
                expected,
                true,
            );
        }
        Fixture::new().check(
            &format!("DROP TABLE {parent}; DROP TABLE {messages}"),
            expected,
            false,
        );
    }
    Fixture::new().check(
        "ALTER TABLE session_message RENAME COLUMN type TO missing",
        V1,
        true,
    );
    Fixture::new().check("DROP TABLE session; DROP TABLE session_message", &[], true);
}

#[test]
fn oversized_or_unusable_ids_do_not_block_independent_measurements() {
    for edit in [
        "id=zeroblob(10000000)",
        "session_id=zeroblob(10000000)",
        "id=CAST(zeroblob(10000000) AS TEXT)",
        "time_updated=zeroblob(10000000)",
        "id='bad/field'",
        "id=NULL",
        "session_id=X'73'",
    ] {
        Fixture::new().check(&format!("UPDATE session_message SET {edit}"), V1, true);
    }
    Fixture::new().check(
        "UPDATE session_v2 SET id=CAST(zeroblob(10000000) AS TEXT)",
        V1,
        true,
    );
}
