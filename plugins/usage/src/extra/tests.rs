use super::*;
use rusqlite::{Connection, params};
use std::{collections::HashSet, fs};
use tempfile::tempdir;

mod recovery;
mod replay;

const STAMP: &str = "2024-01-01T00:00:00.123Z";
const TIME: i64 = 1_704_067_200_123;
const PRIVATE: &str = "NEVER_EXPORT_THIS_CONTENT";
const CLAUDE: &str = ".claude/projects/sample/main.jsonl";
const GEMINI: &str = ".gemini/tmp/sample/chats/session-x.jsonl";
const PI: &str = ".pi/agent/sessions/sample/main.jsonl";
const OPENCODE: &str = ".local/share/opencode/opencode.db";

fn call(home: &Path, app: &str, input: Value) -> Result<Value> {
    let request: Call = serde_json::from_value(json!({
        "node":"local", "app":app, "instance":"default", "phase":"query",
        "capability":"usage.collect", "input":input
    }))?;
    collect(
        &home.join("cache"),
        home,
        &request,
        &CLIENTS.map(|(app, _)| app),
    )
}

fn page(home: &Path, app: &str, cursor: &Value) -> Value {
    let page = call(home, app, json!({"cursor":cursor})).unwrap();
    assert!(!page.to_string().contains(PRIVATE));
    assert!(!page.to_string().contains(home.to_str().unwrap()));
    page
}

fn write(home: &Path, name: &str, rows: &[Value]) -> PathBuf {
    let path = home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = String::new();
    for v in rows {
        body.push_str(&v.to_string());
        body.push('\n');
    }
    fs::write(&path, body).unwrap();
    path
}

fn claude(id: &str, output: u64) -> Value {
    json!({"type":"assistant","timestamp":STAMP,"message":{
        "id":id,"model":"claude-test","stop_reason":"end_turn","content":PRIVATE,
        "usage":{"input_tokens":10,"output_tokens":output,
            "cache_read_input_tokens":2,"cache_creation_input_tokens":4}}})
}

#[test]
fn rejects_injected_targets_and_preserves_empty_cursors() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    for body in [
        json!({"path":"/other"}),
        json!({"app":"pi"}),
        json!({"app":3}),
        json!({"cursor":"bad"}),
        json!({"limit":0}),
        json!({"limit":501}),
        json!({"limit":null}),
    ] {
        assert!(call(h, "claude", body).is_err());
    }
    assert!(call(h, "codex", json!({})).is_err());
    for (app, _) in CLIENTS {
        let empty = page(h, app, &Value::Null);
        assert_eq!(empty["records"], json!([]));
        assert_eq!(empty["deferred"], 0);
        assert_eq!(empty["coverage"], "default_only");
        assert_eq!(page(h, app, &empty["cursor"]), empty);
    }
    assert_eq!(fs::read_dir(h).unwrap().count(), 1);
}

#[test]
fn each_optional_reader_checks_both_app_fields_before_accessing_storage() {
    for (app, _) in CLIENTS {
        let temp = tempdir().unwrap();
        let cache = temp.path().join("cache");
        for (other, _) in CLIENTS {
            if app == other {
                continue;
            }
            for (target, input) in [
                (other, json!({})),
                (other, json!({"app":other})),
                ("", json!({"app":other})),
                (app, json!({"app":other})),
                (other, json!({"app":app})),
            ] {
                let request = serde_json::from_value(json!({
                    "node":"local","app":target,"instance":"default","phase":"query",
                    "capability":"usage.collect","input":input
                }))
                .unwrap();
                assert!(collect(&cache, temp.path(), &request, &[app]).is_err());
                assert!(!cache.exists());
            }
        }
    }
}

#[test]
fn claude_prefers_finished_copies_and_never_rolls_back_to_a_draft() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let mut draft = claude("msg_one", 1);
    draft["message"]["stop_reason"] = Value::Null;
    draft["timestamp"] = json!("2024-01-01T00:00:01Z");
    write(h, CLAUDE, &[draft]);
    let workflow = ".claude/projects/sample/session/subagents/workflows/wf_123/agent.jsonl";
    let mut final_row = claude("msg_one", 8);
    final_row["message"]["usage"]["service_tier"] = json!("priority");
    let file = write(h, workflow, &[final_row]);
    let first = page(h, "claude", &Value::Null);
    let row = &first["records"][0];
    assert_eq!(first["records"].as_array().unwrap().len(), 1);
    assert_eq!(row["output"], 8);
    assert_eq!(row["tier_source"], "response");
    assert_eq!(row["source"], "session_log");
    assert_eq!(row["id"], "session:msg_one");
    assert_eq!(row["revision"], 1);
    assert_eq!(row["cost_kind"], "unknown");
    fs::remove_file(file).unwrap();
    assert_eq!(page(h, "claude", &first["cursor"])["records"], json!([]));
    write(h, workflow, &[claude("msg_one", 18)]);
    let corrected = page(h, "claude", &first["cursor"]);
    assert_eq!(corrected["records"][0]["revision"], 2);
    assert_eq!(corrected["records"][0]["output"], 18);
    assert_eq!(page(h, "claude", &first["cursor"]), corrected);
}

#[test]
fn late_claude_completion_revises_a_draft_with_a_later_clock() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let mut draft = claude("msg_one", 1);
    draft["message"]["stop_reason"] = Value::Null;
    draft["timestamp"] = json!("2024-01-01T00:00:01Z");
    write(h, CLAUDE, &[draft]);
    let first = page(h, "claude", &Value::Null);
    assert_eq!(first["records"][0]["output"], 1);
    let file = write(
        h,
        ".claude/projects/sample/done.jsonl",
        &[claude("msg_one", 8)],
    );
    let next = page(h, "claude", &first["cursor"]);
    assert_eq!(next["records"][0]["output"], 8);
    assert_eq!(next["records"][0]["at"], TIME / 1000);
    assert_eq!(next["records"][0]["revision"], 2);
    assert_eq!(page(h, "claude", &first["cursor"]), next);
    fs::remove_file(file).unwrap();
    assert_eq!(page(h, "claude", &next["cursor"])["records"], json!([]));
    assert_eq!(page(h, "claude", &Value::Null)["records"], next["records"]);
}

#[test]
fn old_cache_with_advanced_rank_and_stale_measurement_resumes_from_its_cursor() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    write(h, CLAUDE, &[claude("corrected", 8), claude("other", 3)]);
    let first = page(h, "claude", &Value::Null);
    let db = fs::read_dir(h.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // Recreate a pre-fix journal. The winner and file stamps were persisted,
    // but the published row is still the later-dated draft.
    let db = Connection::open(db).unwrap();
    db.execute_batch(
        "PRAGMA user_version=0;
         UPDATE metering SET payload=json_set(payload,'$.at',1704067201,'$.output',1)
         WHERE id='session:corrected';",
    )
    .unwrap();
    drop(db);
    let next = page(h, "claude", &first["cursor"]);
    assert_eq!(next["generation"], first["generation"]);
    assert_eq!(next["records"].as_array().unwrap().len(), 1);
    let row = &next["records"][0];
    assert_eq!(row["id"], "session:corrected");
    assert_eq!(row["output"], 8);
    assert_eq!(row["revision"], 2);
    assert_eq!(page(h, "claude", &next["cursor"])["records"], json!([]));
}

#[test]
fn copies_with_equally_strong_but_different_evidence_are_deferred() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    write(h, CLAUDE, &[claude("shared", 1)]);
    let duplicate = write(
        h,
        ".claude/projects/sample/session/subagents/a.jsonl",
        &[claude("shared", 2)],
    );
    let first = page(h, "claude", &Value::Null);
    assert_eq!(first["records"], json!([]));
    assert_eq!(first["deferred"], 1);
    fs::remove_file(duplicate).unwrap();
    let resolved = page(h, "claude", &first["cursor"]);
    assert_eq!(resolved["deferred"], 0);
    assert_eq!(resolved["records"][0]["revision"], 1);
}

#[test]
fn malformed_lines_and_oversized_tool_payloads_do_not_hide_later_measurements() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let file = write(h, CLAUDE, &[]);
    let mut missing = claude("missing", 2);
    missing["message"]["usage"]["cache_creation_input_tokens"] = Value::Null;
    let mut body = format!("{missing}\n{}\n", "x".repeat(files::MAX_LINE + 10));
    for v in [
        claude("sk-private", 1),
        claude("../unsafe", 1),
        claude("huge", u64::MAX),
        claude("good", 1),
    ] {
        body.push_str(&format!("{v}\n"));
    }
    fs::write(file, body + "{").unwrap();
    let p = page(h, "claude", &Value::Null);
    assert_eq!(p["coverage"], "partial");
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    assert_eq!(p["records"][0]["id"], "session:good");
    for entry in fs::read_dir(h.join("cache")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        for raw in [PRIVATE, "sk-private", "unsafe", h.to_str().unwrap()] {
            assert!(!bytes.windows(raw.len()).any(|w| w == raw.as_bytes()));
        }
    }
}

#[test]
fn bounded_batches_resume_after_restart_or_loss_of_the_local_journal() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let samples = (0..711)
        .map(|i| claude(&format!("msg_{i}"), i))
        .collect::<Vec<_>>();
    write(h, CLAUDE, &samples);
    write(h, ".claude/projects/second/copy.jsonl", &samples);
    let mut cursor = Value::Null;
    let mut ids = HashSet::new();
    loop {
        let input = json!({"cursor":cursor, "limit":181});
        let p = call(h, "claude", input.clone()).unwrap();
        assert_eq!(p, call(h, "claude", input).unwrap());
        for r in p["records"].as_array().unwrap() {
            assert!(ids.insert(r["id"].clone()));
        }
        cursor = p["cursor"].clone();
        assert_eq!(p["remaining"], 711 - ids.len());
        if p["has_more"] == false {
            break;
        }
    }
    assert_eq!(ids.len(), 711);
    let done = page(h, "claude", &cursor);
    assert_eq!(done["records"], json!([]));
    let db = fs::read_dir(h.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(db).unwrap();
    let recovered = page(h, "claude", &cursor);
    assert_ne!(recovered["generation"], done["generation"]);
    assert_eq!(recovered["remaining"], 611);
    assert!(ids.contains(&recovered["records"][0]["id"]));
}

fn gemini(id: &str, output: u64) -> Value {
    json!({"type":"gemini","id":id,"timestamp":STAMP,"model":"gemini-test","content":PRIVATE,
        "tokens":{"input":100,"output":output,"cached":12,"thoughts":4}})
}

#[test]
fn gemini_migration_replaces_a_newer_dated_snapshot_only_once() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let mut frozen = gemini("m", 1);
    frozen["timestamp"] = json!("2024-01-01T00:00:01Z");
    write(
        h,
        GEMINI.trim_end_matches('l'),
        &[json!({"sessionId":"s","messages":[frozen]})],
    );
    let first = page(h, "gemini", &Value::Null);
    assert_eq!(first["records"][0]["output"], 5);
    let live = write(h, GEMINI, &[json!({"sessionId":"s"}), gemini("m", 7)]);
    let next = page(h, "gemini", &first["cursor"]);
    assert_eq!(next["records"][0]["output"], 11);
    assert_eq!(next["records"][0]["revision"], 2);
    fs::remove_file(live).unwrap();
    assert_eq!(page(h, "gemini", &next["cursor"])["records"], json!([]));
}

#[test]
fn gemini_replays_updates_checkpoints_and_rewinds_before_accounting() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    write(
        h,
        GEMINI.trim_end_matches('l'),
        &[json!({"sessionId":"a","messages":[gemini("frozen",999)]})],
    );
    let header = json!({"sessionId":"a"});
    write(
        h,
        GEMINI,
        &[
            header.clone(),
            gemini("old", 1),
            json!({"$set":{"messages":[gemini("keep", 2),{"type":"user","id":"anchor","content":PRIVATE}]}}),
            gemini("keep", 7),
            gemini("remove", 22),
            json!({"$rewindTo":"anchor"}),
        ],
    );
    let p = page(h, "gemini", &Value::Null);
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    let r = &p["records"][0];
    assert_eq!(r["id"], "gemini_session:a:keep");
    assert_eq!(r["input"], 88);
    assert_eq!(r["output"], 11);
    assert_eq!(r["cache_read"], 12);
    assert_eq!(r["cache_write"], 0);
    let mut invalid = gemini("invalid", 12);
    invalid["tokens"]["input"] = json!(1);
    let mut missing = gemini("missing", 10);
    missing["tokens"]["thoughts"] = Value::Null;
    write(h, GEMINI, &[header, gemini("keep", 9), invalid, missing]);
    let p = page(h, "gemini", &p["cursor"]);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    assert_eq!(p["records"][0]["revision"], 2);
    assert_eq!(p["records"][0]["output"], 13);
}

#[test]
fn uncertain_gemini_replay_does_not_affect_an_independent_document() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let file = write(h, GEMINI, &[]);
    fs::write(
        file,
        format!("{{\"sessionId\":\"x\"}}\n{}\n{{", gemini("live", 3)),
    )
    .unwrap();
    write(
        h,
        ".gemini/tmp/sample/chats/session-y.json",
        &[json!({"sessionId":"y","messages":[gemini("saved", 4)]})],
    );
    let p = page(h, "gemini", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    assert_eq!(p["records"][0]["id"], "gemini_session:y:saved");
}

#[test]
fn pi_forks_have_one_stable_typed_request_key_without_projected_usage() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let usage = json!({"input":13,"output":23,"cacheRead":6,"cacheWrite":7});
    let record = json!({"type":"message","id":"1234abcd","timestamp":STAMP,"message":{
        "role":"assistant","model":"requested","responseModel":"pi-test","stopReason":"aborted",
        "content":PRIVATE,"errorMessage":PRIVATE,"responseId":"private-response","usage":usage}});
    let header = json!({"type":"session","id":"origin"});
    write(h, PI, &[header.clone(), record.clone()]);
    write(
        h,
        ".pi/agent/sessions/other/fork.jsonl",
        &[
            json!({"type":"session","id":"fork"}),
            record.clone(),
            json!({"type":"compaction","id":"cmp", "timestamp":TIME+3000,"summary":PRIVATE,
            "usage":usage, "details":{"retainedTail":[record]}}),
            json!({"type":"message","id":"tool","message":{"role":"toolResult",
            "details":{"results":[{"sessionFile":"../secret","usage":usage}]}}}),
        ],
    );
    let p = page(h, "pi", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 2);
    let r = &p["records"][1];
    assert_eq!(
        r["id"],
        "pi_session:9bec092e58016fe56c851dc3da45cb8b173829bc6003f9bcad059bdce96314e8"
    );
    assert_eq!(r["request_model"], "requested");
    assert_eq!(r["model"], "pi-test");
    assert_eq!(r["metadata_v2"]["outcome"], "cancelled");
    assert!(!p.to_string().contains("private-response"));
    assert_eq!(p["records"][0]["model"], "unknown");
}

#[test]
fn grok_completed_models_are_totals_and_duplicate_archives_do_not_add_requests() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let u = json!({"inputTokens":20,"outputTokens":7,"cachedReadTokens":5,
        "reasoningTokens":3,"modelCalls":2,"costUsdTicks":123});
    let make = |id: &str| {
        json!({"method":"_x.ai/session/update","timestamp":TIME/1000,
        "params":{"update":{"sessionUpdate":"turn_completed","prompt_id":id,"usage":{
            "inputTokens":40,"outputTokens":14,"modelUsage":{"a":u,"b":u}}}}})
    };
    let mut partial = make("p1");
    partial["params"]["update"]["sessionUpdate"] = json!("in_progress");
    let mut bad = make("bad");
    bad["params"]["update"]["prompt_id"] = Value::Null;
    write(
        h,
        ".grok/sessions/demo/s/updates.jsonl",
        &[make("p1"), partial, make("p2"), bad],
    );
    write(
        h,
        ".grok/archived_sessions/demo/s/updates.jsonl",
        &[make("p1")],
    );
    let p = page(h, "grokbuild", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 4);
    for r in p["records"].as_array().unwrap() {
        assert_eq!(r["source"], "grok_session");
        assert_eq!(r["input"], 15);
        assert_eq!(r["output"], 7);
        assert_eq!(r["cache_read"], 5);
        assert_eq!(r["cost_kind"], "unknown");
    }
}

fn open_database(home: &Path) -> Connection {
    let path = home.join(OPENCODE);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE session(id TEXT PRIMARY KEY);
        INSERT INTO session VALUES ('s');
        CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,data TEXT,time_updated INTEGER);
        CREATE TABLE session_v2(id TEXT PRIMARY KEY);
        INSERT INTO session_v2 VALUES ('s');
        CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,data TEXT,time_updated INTEGER,type TEXT);").unwrap();
    db
}

fn oc_data(output: u64) -> Value {
    json!({"role":"assistant","model":{"id":"open-test"},"content":PRIVATE,
           "time":{"created":TIME,"completed":TIME+1000},
           "tokens":{"input":10,"output":output,"reasoning":2,"cache":{"read":5,"write":6}}})
}

#[test]
fn opencode_wal_v2_wins_ties_and_newer_drafts_block_stale_fallback() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let db = open_database(h);
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    db.execute(
        "INSERT INTO message VALUES ('m','s',?1,1)",
        [oc_data(1).to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO session_message VALUES ('m','s',?1,1,'assistant')",
        [oc_data(11).to_string()],
    )
    .unwrap();
    let mut compaction = oc_data(3);
    compaction["time"]["completed"] = Value::Null;
    compaction["status"] = json!("failed");
    db.execute(
        "INSERT INTO session_message VALUES ('c','s',?1,1,'compaction')",
        [compaction.to_string()],
    )
    .unwrap();
    let p = page(h, "opencode", &Value::Null);
    assert_eq!(p["deferred"], 0);
    assert_eq!(p["records"].as_array().unwrap().len(), 2);
    let rows = p["records"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|r| r["id"] == "opencode_session:s:m")
        .unwrap();
    assert_eq!(row["output"], 13);
    assert_eq!(row["model"], "open-test");
    let mut draft = oc_data(20);
    draft["time"]["completed"] = Value::Null;
    db.execute(
        "UPDATE message SET data=?1,time_updated=2",
        [draft.to_string()],
    )
    .unwrap();
    let next = page(h, "opencode", &p["cursor"]);
    assert_eq!(next["deferred"], 1);
    assert_eq!(next["records"], json!([]));
    // A newer edit can also correct the original creation time backwards.
    let mut final_edit = oc_data(20);
    final_edit["time"]["created"] = json!(TIME - 1000);
    db.execute(
        "UPDATE message SET data=?1,time_updated=?2",
        params![final_edit.to_string(), 3],
    )
    .unwrap();
    let next = page(h, "opencode", &p["cursor"]);
    assert_eq!(next["records"][0]["revision"], 2);
    assert_eq!(next["records"][0]["output"], 22);
    assert_eq!(next["records"][0]["at"], TIME / 1000 - 1);
    drop(db);
    let before = fs::read(h.join(OPENCODE)).unwrap();
    assert_eq!(page(h, "opencode", &next["cursor"])["records"], json!([]));
    assert_eq!(fs::read(h.join(OPENCODE)).unwrap(), before);
    assert!(!h.join(format!("{OPENCODE}-wal")).exists());
    assert!(!h.join(format!("{OPENCODE}-shm")).exists());
}

#[test]
fn opencode_oversized_message_is_isolated_from_completed_rows() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let db = open_database(h);
    db.execute(
        "INSERT INTO message VALUES ('huge','s',zeroblob(10000000),1)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO message VALUES ('m','s',?1,1)",
        [oc_data(5).to_string()],
    )
    .unwrap();
    let p = page(h, "opencode", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    assert_eq!(p["records"][0]["id"], "opencode_session:s:m");
}

#[test]
fn opencode_defers_broken_layouts_and_unpaired_wal_files() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let db = open_database(h);
    db.execute_batch("DROP TABLE message; CREATE VIEW message AS SELECT * FROM session_message;")
        .unwrap();
    drop(db);
    let p = page(h, "opencode", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert_eq!(p["records"], json!([]));
    fs::write(h.join(format!("{OPENCODE}-wal")), PRIVATE).unwrap();
    let p = page(h, "opencode", &Value::Null);
    assert_eq!(p["deferred"], 1);
    assert!(!h.join(format!("{OPENCODE}-shm")).exists());
}

#[cfg(unix)]
#[test]
fn linked_roots_directories_and_files_are_never_session_sources() {
    use std::os::unix::fs::symlink;
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let other = write(h, "unrelated/main.jsonl", &[claude("outside", 100)]);
    write(h, CLAUDE, &[claude("inside", 10)]);
    symlink(&other, h.join(".claude/projects/sample/link.jsonl")).unwrap();
    symlink(other.parent().unwrap(), h.join(".claude/projects/other")).unwrap();
    let p = page(h, "claude", &Value::Null);
    assert_eq!(p["coverage"], "partial");
    assert_eq!(p["records"].as_array().unwrap().len(), 1);
    assert_eq!(p["records"][0]["id"], "session:inside");
    symlink(h.join("unrelated"), h.join(".pi")).unwrap();
    assert_eq!(page(h, "pi", &Value::Null)["coverage"], "partial");
}
