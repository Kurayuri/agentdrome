use super::*;
use tempfile::tempdir;

fn token(at: i64, input: u64) -> Value {
    json!({"timestamp":at,"type":"event_msg","payload":{"type":"token_count","info":{
        "total_token_usage":{"input_tokens":input,"output_tokens":input/2,"cached_input_tokens":input/5}}}})
}

fn scan(base: &Path, app: &str, cursor: Option<&str>, limit: usize) -> Value {
    collect(
        &base.join("cache"),
        app,
        base,
        &[],
        Request {
            cursor: cursor.map(str::to_owned),
            limit: Some(limit),
        },
    )
    .unwrap()
}

#[test]
fn compressed_parent_recovers_child_and_durable_batches() {
    let d = tempdir().unwrap();
    let base = d.path();
    let sessions = base.join("sessions/2026/10/01");
    fs::create_dir_all(&sessions).unwrap();
    let a = token(11, 100);
    let b = token(13, 180);
    let child = [
        json!({"type":"session_meta","timestamp":15,"payload":{"id":"b","forked_from_id":"a"}}),
        a.clone(),
        b.clone(),
        token(16, 210),
    ]
    .map(|v| v.to_string())
    .join("\n");
    fs::write(sessions.join("rollout-b.jsonl"), child).unwrap();
    let skipped = scan(base, "codex", None, 5);
    assert_eq!(skipped["deferred"], 1);
    assert_eq!(skipped["records"], json!([]));
    let parent = [
        json!({"type":"session_meta","payload":{"id":"a","instructions":"DO_NOT_EXPORT"}}),
        json!({"type":"turn_context","payload":{"model":"first","effort":"medium"}}),a.clone(),a,
        json!({"type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"a","thread_settings":{"model":"second","service_tier":"priority"}}}),b,
    ].map(|v|v.to_string()).join("\n");
    fs::write(
        sessions.join("rollout-a.jsonl.zst"),
        zstd::encode_all(parent.as_bytes(), 1).unwrap(),
    )
    .unwrap();
    let page = scan(base, "codex", skipped["cursor"].as_str(), 2);
    assert_eq!(page["has_more"], true);
    assert_eq!(page["remaining"], 1);
    assert_eq!(page["records"][0]["id"], "codex_session:thread-v1:b:3");
    assert_eq!(page["records"][0]["input"], 24);
    assert_eq!(page["records"][1]["model"], "second");
    assert_eq!(page["records"][1]["input"], 64);
    assert_eq!(page["records"][1]["tier"], "priority");
    assert!(!page.to_string().contains("DO_NOT_EXPORT"));
    let last = scan(base, "codex", page["cursor"].as_str(), 2);
    assert_eq!(last["records"][0]["input"], 80);
    assert_eq!(last["records"][0]["effort"], "medium");
    assert_eq!(last["remaining"], 0);
    assert_eq!(last["has_more"], false);
    assert_eq!(last, scan(base, "codex", page["cursor"].as_str(), 2));
    assert_eq!(
        scan(base, "codex", last["cursor"].as_str(), 2)["records"],
        json!([])
    );
}

#[test]
fn agy_revisions_and_partial_lines() {
    let d = tempdir().unwrap();
    let base = d.path();
    let dir = base.join("antigravity-cli/brain/s1/.system_generated/logs");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("transcript_full.jsonl");
    let mut sample = json!({"type":"PLANNER_RESPONSE","created_at":"2026-03-12T05:31:00Z","step_index":3,"model":"demo","status":"DONE","input_tokens":80,"cache_read_tokens":10,"content":"NO_PROMPTS"});
    fs::write(
        &source,
        format!("{sample}\n{{\"type\":\"PLANNER_RESPONSE\""),
    )
    .unwrap();
    let initial = scan(base, "agy", None, 10);
    assert_eq!(initial["records"][0]["input"], 80);
    assert_eq!(initial["records"][0]["id"], "agy:s1:3");
    assert!(!initial.to_string().contains("NO_PROMPTS"));
    sample["output_tokens"] = json!(7);
    fs::write(&source, format!("{sample}\n{sample}")).unwrap();
    let next = scan(base, "agy", initial["cursor"].as_str(), 10);
    assert_eq!(next["records"].as_array().unwrap().len(), 1);
    assert_eq!(next["records"][0]["revision"], 2);
    assert_eq!(next["records"][0]["output"], 7);
}

#[test]
fn the_last_page_of_a_resumed_scan_includes_new_sessions() {
    let dir = tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let write = |id: &str, at: i64| {
        let meta = json!({"type":"session_meta","payload":{"id":id}});
        fs::write(
            sessions.join(format!("rollout-{id}.jsonl")),
            format!("{meta}\n{}", token(at, 100)),
        )
        .unwrap();
    };
    write("oldest", 1);
    write("yesterday", 100_000);
    let head = scan(dir.path(), "codex", None, 1);
    assert_eq!(head["records"][0]["at"], 100_000);
    assert_eq!(head["remaining"], 1);
    write("today", 200_000);
    let middle = scan(dir.path(), "codex", head["cursor"].as_str(), 1);
    assert_eq!(middle["records"][0]["at"], 1);
    assert_eq!(middle["remaining"], 1);
    assert_eq!(middle["has_more"], true);
    let end = scan(dir.path(), "codex", middle["cursor"].as_str(), 1);
    assert_eq!(end["records"][0]["at"], 200_000);
    assert_eq!(end["remaining"], 0);
    assert_eq!(end["has_more"], false);
}

#[test]
fn interrupted_refresh_preserves_only_the_rebuildable_cache() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let initial = scan(base, "codex", None, 1);
    let path = fs::read_dir(base.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_mid_scan BEFORE INSERT ON metering
        WHEN (SELECT count(*) FROM metering) = 1 BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )
    .unwrap();
    let sessions = base.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    for id in ["a", "b"] {
        let meta = json!({"type":"session_meta","payload":{"id":id}});
        fs::write(
            sessions.join(format!("rollout-{id}.jsonl")),
            format!("{meta}\n{}", token(123, 100)),
        )
        .unwrap();
    }
    assert!(refresh(&mut db, "codex", base, &[], Duration::ZERO).is_err());
    let count = |table: &str| {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get::<_, u64>(0)
        })
        .unwrap()
    };
    assert_eq!(count("files"), 2);
    assert_eq!(count("metering"), 0);
    db.execute_batch("DROP TRIGGER fail_mid_scan").unwrap();
    let recovered = scan(base, "codex", initial["cursor"].as_str(), 10);
    assert_eq!(recovered["records"].as_array().unwrap().len(), 2);
    assert_eq!(recovered["remaining"], 0);
}

#[test]
fn newer_measurements_win_when_duplicated_across_compatible_roots() {
    let dir = tempdir().unwrap();
    let write = |app: &str, timestamp: i64, input: u64| {
        let folder = dir
            .path()
            .join(app)
            .join("brain/thread/.system_generated/logs");
        fs::create_dir_all(&folder).unwrap();
        let value = json!({"type":"PLANNER_RESPONSE","status":"DONE","step_index":1,"created_at":timestamp,"input_tokens":input});
        fs::write(folder.join("transcript_full.jsonl"), value.to_string()).unwrap();
    };
    write("antigravity-cli", 101, 101);
    write("antigravity", 100, 100);
    let page = scan(dir.path(), "agy", None, 1);
    assert_eq!(page["records"][0]["input"], 101);
    assert_eq!(page["records"][0]["revision"], 1);
    assert_eq!(page["remaining"], 0);
    write("antigravity", 101, 55);
    let next = scan(dir.path(), "agy", page["cursor"].as_str(), 1);
    assert_eq!(next["records"], json!([]));
    assert_eq!(next["deferred"], 1);
    assert_eq!(scan(dir.path(), "agy", None, 1)["records"], page["records"]);
    write("antigravity", 99, 99);
    let ok = scan(dir.path(), "agy", next["cursor"].as_str(), 1);
    assert_eq!(ok["records"], json!([]));
    assert_eq!(ok["deferred"], 0);
}

#[test]
fn response_usage_only_fills_empty_deltas_and_preserves_ordinals() {
    let d = tempdir().unwrap();
    let dir = d.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let compact = json!({"type":"token_usage_record","timestamp":10,"payload":{"response_id":"r","usage":{"input_tokens":10,"cached_input_tokens":2,"output_tokens":4}}});
    let empty = json!({"type":"event_msg","timestamp":10,"payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":0,"output_tokens":0}}}});
    let normal = json!({"type":"event_msg","timestamp":11,"payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":10,"output_tokens":4}}}});
    let lines = [
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        compact.clone(),
        empty,
        compact,
        normal,
    ]
    .map(|v| v.to_string())
    .join("\n");
    fs::write(dir.join("rollout-thread.jsonl"), lines).unwrap();
    let batch = scan(d.path(), "codex", None, 50);
    assert_eq!(
        batch["records"][1]["id"],
        "codex_session:thread-v1:thread:usage:r"
    );
    assert_eq!(batch["records"][1]["input"], 8);
    assert_eq!(
        batch["records"][0]["id"],
        "codex_session:thread-v1:thread:1"
    );
    assert_eq!(batch["records"].as_array().unwrap().len(), 2);
}

#[test]
fn descendants_replay_only_the_inherited_prefix_and_continuations_keep_baseline() {
    let dir = tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let put = |name: &str, start: i64, meta: Value, events: &[(i64, u64)]| {
        let lines =
            std::iter::once(json!({"type":"session_meta","timestamp":start,"payload":meta}))
                .chain(events.iter().map(|&(at, input)| token(at, input)))
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join("\n");
        fs::write(sessions.join(format!("rollout-{name}.jsonl")), lines).unwrap();
    };
    put("a", 10, json!({"id":"a"}), &[(11, 100), (12, 180)]);
    put(
        "b",
        13,
        json!({"id":"b","forked_from_id":"a"}),
        &[(11, 100), (12, 180), (14, 230)],
    );
    put(
        "c",
        15,
        json!({"id":"c","source":{"subagent":{"thread_spawn":{"parent_thread_id":"b"}}}}),
        &[(11, 100), (12, 180), (14, 230), (16, 270)],
    );
    put(
        "b_page",
        17,
        json!({"id":"b","history_base":{"thread_id":"b"}}),
        &[(18, 280)],
    );
    let result = scan(dir.path(), "codex", None, 40);
    assert_eq!(result["deferred"], 0);
    let rows = result["records"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    let row = |id: &str| {
        rows.iter().find(|r| r["id"] == id).unwrap()["input"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(row("codex_session:thread-v1:b:3"), 40);
    assert_eq!(row("codex_session:thread-v1:page:1"), 40);
    assert_eq!(row("codex_session:thread-v1:c:4"), 32);
}
