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
        &[Source::default_home(app, base.into())],
        Request {
            cursor: cursor.map(str::to_owned),
            limit: Some(limit),
        },
        Scanner::Incremental,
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
    assert!(
        refresh(
            &mut db,
            "codex",
            &[Source::default_home("codex", base.into())],
            Scanner::Incremental,
            Duration::ZERO
        )
        .is_err()
    );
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
    // The newer file can disappear while an older archive remains visible.
    fs::remove_file(
        dir.path()
            .join("antigravity-cli/brain/thread/.system_generated/logs/transcript_full.jsonl"),
    )
    .unwrap();
    let old_only = scan(dir.path(), "agy", page["cursor"].as_str(), 1);
    assert_eq!(old_only["records"], json!([]));
    assert_eq!(scan(dir.path(), "agy", None, 1)["records"], page["records"]);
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
        supplement_ref("codex_session:thread-v1:thread:usage:r").unwrap()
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

#[test]
fn independent_generations_rebuild_ignoring_stale_timestamps() {
    let d = tempdir().unwrap();
    let base = d.path();
    let sessions = base.join("archived_sessions");
    fs::create_dir_all(&sessions).unwrap();
    let file = sessions.join("rollout-a.jsonl");
    let write = |n| {
        let meta = json!({"type":"session_meta","payload":{"id":"a"}});
        fs::write(&file, format!("{meta}\n{}", token(50, n))).unwrap();
    };
    write(100);
    let date = file.metadata().unwrap().modified().unwrap();
    let first = scan(base, "codex", None, 10);
    let rescan = |cursor: &Value| {
        collect(
            &base.join("independent"),
            "codex",
            &[Source::default_home("codex", base.into())],
            Request {
                cursor: cursor.as_str().map(str::to_owned),
                limit: Some(10),
            },
            Scanner::Rescan,
        )
        .unwrap()
    };
    let second = rescan(&first["cursor"]);
    assert_eq!(first["source_id"], "codex_session");
    assert_eq!(first["cursor_version"], 1);
    assert_eq!(first["records"], second["records"]);
    assert_ne!(first["generation"], second["generation"]);
    assert_eq!(
        second["cursor"],
        format!("{}:1", second["generation"].as_str().unwrap())
    );
    // The alternate implementation compares the actual contents of every
    // file, even after replacement with an equal-length, equal-mtime file.
    write(150);
    fs::File::open(&file).unwrap().set_modified(date).unwrap();
    let updated = rescan(&second["cursor"]);
    assert_eq!(updated["records"][0]["revision"], 2);
    assert_eq!(updated["records"][0]["input"], 120);
    assert_eq!(updated["records"][0]["id"], first["records"][0]["id"]);
    assert_eq!(rescan(&updated["cursor"])["records"], json!([]));
}

#[test]
fn parser_upgrade_keeps_v1_cursor_revision_and_original_observation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let sessions = root.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let meta = json!({"type":"session_meta","payload":{"id":"a"}});
    fs::write(
        sessions.join("rollout-a.jsonl"),
        format!("{meta}\n{}", token(81, 100)),
    )
    .unwrap();
    let first = scan(root, "codex", None, 2);
    let mut old = first["records"][0].clone();
    old.as_object_mut().unwrap().remove("metadata_v2");
    old["revision"] = json!(0);
    let cache = fs::read_dir(root.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let db = Connection::open(cache).unwrap();
    db.execute(
        "UPDATE metering SET revision=17, payload=?1",
        [old.to_string()],
    )
    .unwrap();
    db.execute_batch("DELETE FROM inventory; DELETE FROM files")
        .unwrap();
    drop(db);
    let same = scan(root, "codex", first["cursor"].as_str(), 2);
    assert_eq!(same["records"], json!([]));
    let old_page = scan(root, "codex", None, 2);
    old["revision"] = json!(17);
    assert_eq!(old_page["records"], json!([old]));
    assert_eq!(old_page["cursor"], first["cursor"]);
}

#[test]
fn archived_codex_request_and_response_metadata_are_distinct() {
    let dir = tempdir().unwrap();
    let sessions = dir.path().join("archived_sessions");
    fs::create_dir_all(&sessions).unwrap();
    let lines = [
        json!({"type":"session_meta","timestamp":101,"payload":{"id":"s","model_provider":"agentdrome_route"}}),
        json!({"type":"turn_context","payload":{"model":"asked","service_tier":"priority","reasoning_effort":"xhigh"}}),
        json!({"type":"token_usage_record","timestamp":103,"payload":{"response_id":"resp_example",
            "model":"actual","service_tier":"default","usage":{"input_tokens":100,"output_tokens":50}}}),
        json!({"type":"event_msg","timestamp":104,"payload":{"type":"token_count","info":{
            "last_token_usage":{"input_tokens":100,"output_tokens":50}}}}),
    ].map(|v|v.to_string()).join("\n");
    fs::write(
        sessions.join("rollout-s.jsonl.zst"),
        zstd::encode_all(lines.as_bytes(), 1).unwrap(),
    )
    .unwrap();
    let discovery = crate::sources::Discovery::from_reply(
        "codex",
        dir.path().into(),
        json!({
            "roots":[], "schema":2, "default_bindings":[
                {"since":100,"account_ref":"selected","provider_ref":"route","provider_revision":3,
                  "alias":"agentdrome_route","config_revision":"rev-1","evidence":"selected"},
                {"since":102,"account_ref":"later","provider_ref":"route","provider_revision":4,
                  "alias":"agentdrome_route","config_revision":"rev-2","evidence":"selected"},
                {"since":99,"account_ref":"another","provider_ref":"other","provider_revision":1,
                  "alias":"agentdrome_another","config_revision":"rev-3","evidence":"selected"},
            ]
        }),
    )
    .unwrap();
    let page = collect(
        &dir.path().join("cache"),
        "codex",
        &discovery.homes,
        Request {
            cursor: None,
            limit: None,
        },
        Scanner::Incremental,
    )
    .unwrap();
    let row = &page["records"][0];
    let meta = &row["metadata_v2"];
    assert_eq!(row["id"], "codex_session:thread-v1:s:1");
    assert_eq!(row["tier"], "default");
    assert_eq!(row["tier_source"], "response");
    assert_eq!(row["request_model"], "asked");
    assert_eq!(row["model"], "actual");
    assert_eq!(row["pricing_model"], "actual");
    assert_eq!(row["effort"], "xhigh");
    assert_eq!(meta["request_tier"], "priority");
    assert_eq!(meta["response_tier"], "default");
    assert_eq!(meta["response_model"], "actual");
    assert_eq!(meta["account_ref"], "selected");
    assert_eq!(meta["provider_revision"], "3");
    assert_eq!(
        meta["request_id"],
        agentdrome_metrics::observed::response_ref(&json!("resp_example")).unwrap()
    );
    assert!(!page.to_string().contains("resp_example"));
    assert!(!page.to_string().contains("agentdrome_route"));
}

#[test]
fn compressed_agy_terminal_events_distinguish_missing_counts_and_drafts() {
    let dir = tempdir().unwrap();
    let folder = dir.path().join("brain/attempts/.system_generated/logs");
    fs::create_dir_all(&folder).unwrap();
    let body = ["DONE", "FAILED", "CANCELLED", "RUNNING"]
        .into_iter()
        .enumerate()
        .map(|(i, status)| {
            json!({"type":"PLANNER_RESPONSE","status":status,"step_index":i,
            "model":"actual","request":{"model":"asked","speed":"fast"},"timestamp":100+i,
            "service_tier":"flex","content":"private text"})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        folder.join("transcript_full.jsonl.zst"),
        zstd::encode_all(body.as_bytes(), 1).unwrap(),
    )
    .unwrap();
    let page = scan(dir.path(), "agy", None, 10);
    let records = page["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    for (row, outcome) in records.iter().zip(["cancelled", "failed", "success"]) {
        assert_eq!(row["metadata_v2"]["tokens_known"], false);
        assert_eq!(row["metadata_v2"]["outcome"], outcome);
        assert_eq!(row["metadata_v2"]["request_tier"], "fast");
        assert_eq!(row["metadata_v2"]["response_tier"], "flex");
        assert_eq!(row["request_model"], "asked");
        assert_eq!(row["pricing_model"], "actual");
        assert_eq!(row["cost_kind"], "unknown");
    }
    assert!(!page.to_string().contains("private text"));
}

#[test]
fn copied_codex_page_keeps_later_appends_and_defers_real_forks() {
    let base = tempdir().unwrap();
    let home = |name: &str| base.path().join(name);
    let sources = ["a","b"].map(|name|json!({
            "root":home(name),"source_ref":name,"instance":"managed_cli",
            "bindings":[{"since":1,"config_revision":"one","account_ref":name,"evidence":"selected"}]
        }));
    let discovery = crate::sources::Discovery::from_reply(
        "codex",
        base.path().into(),
        json!({"roots":[home("a"),home("b")],"schema":2,
        "sources":sources}),
    )
    .unwrap();
    let write = |name: &str, values: &[u64]| {
        let dir = home(name).join("sessions");
        fs::create_dir_all(&dir).unwrap();
        let mut rows = vec![json!({"type":"session_meta","payload":{"id":"thread"}}).to_string()];
        for (index, n) in values.iter().enumerate() {
            rows.push(token(10 + index as i64, *n).to_string());
        }
        fs::write(dir.join("rollout-thread.jsonl"), rows.join("\n")).unwrap();
    };
    let poll = |cursor: Option<&str>| {
        collect(
            &base.path().join("cache"),
            "codex",
            &discovery.homes,
            Request {
                cursor: cursor.map(str::to_owned),
                limit: None,
            },
            Scanner::Incremental,
        )
        .unwrap()
    };
    write("a", &[100]);
    write("b", &[100, 150]);
    let page = poll(None);
    assert_eq!(page["deferred"], 0);
    assert_eq!(page["records"].as_array().unwrap().len(), 2);
    assert_eq!(page["records"][0]["metadata_v2"]["account_ref"], "b");
    assert_eq!(page["records"][1]["metadata_v2"]["evidence"], "unknown");
    write("a", &[100, 150, 200]);
    let next = poll(page["cursor"].as_str());
    assert_eq!(next["deferred"], 0);
    assert_eq!(next["records"].as_array().unwrap().len(), 1);
    assert_eq!(next["records"][0]["metadata_v2"]["account_ref"], "a");
    assert_eq!(next["records"][0]["input"], 40);
    assert_eq!(poll(None)["records"][0], page["records"][0]);
    write("b", &[100, 500]);
    let conflict = poll(next["cursor"].as_str());
    assert_eq!(conflict["deferred"], 1);
    assert_eq!(conflict["records"], json!([]));
}

#[test]
fn codex_invalid_counts_never_become_priced_partial_usage_or_a_bad_baseline() {
    let d = tempdir().unwrap();
    let dir = d.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let last = |at: i64, data: Value| json!({"type":"event_msg","timestamp":at,"payload":{"type":"token_count","info":{"last_token_usage":data}}});
    let lines = [
        json!({"type":"session_meta","payload":{"id":"thread"}}),
        last(10, json!({"input_tokens":null,"output_tokens":42})),
        last(
            11,
            json!({"input_tokens":100,"output_tokens":1,"cached_input_tokens":-1}),
        ),
        last(
            12,
            json!({"input_tokens":100,"output_tokens":1,"cache_creation_input_tokens":500}),
        ),
        token(13, 500),
        token(14, 600),
        last(15, json!({"input_tokens":0,"output_tokens":42})),
    ]
    .map(|v| v.to_string())
    .join("\n");
    fs::write(dir.join("rollout-thread.jsonl"), lines).unwrap();
    let page = scan(d.path(), "codex", None, 10);
    assert_eq!(page["deferred"], 0);
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0]["output"], 42);
    assert_eq!(rows[0]["metadata_v2"]["tokens_known"], true);
    assert_eq!(rows[1]["input"], 80);
    for row in &rows[2..] {
        assert_eq!(row["metadata_v2"]["tokens_known"], false);
        for field in ["input", "output", "cache_read", "cache_write"] {
            assert_eq!(row[field], 0);
        }
        assert!(row["cost_usd"].is_null());
    }
}

#[test]
fn legacy_compaction_key_is_projected_without_reissuing_an_event() {
    let d = tempdir().unwrap();
    let dir = d.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let raw = "resp_private";
    let legacy = format!("codex_session:thread-v1:thread:usage:{raw}");
    let alias = supplement_ref(&legacy).unwrap();
    let write = |input: u64| {
        let lines=[
            json!({"type":"session_meta","payload":{"id":"thread"}}),
            json!({"type":"token_usage_record","timestamp":10,"payload":{"response_id":raw,"usage":{"input_tokens":input,"output_tokens":4}}}),
            json!({"type":"event_msg","timestamp":10,"payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":0,"output_tokens":0}}}}),
        ].map(|v|v.to_string()).join("\n");
        fs::write(dir.join("rollout-thread.jsonl"), lines).unwrap();
    };
    write(5);
    let first = scan(d.path(), "codex", None, 5);
    assert_eq!(first["records"][0]["id"], alias);
    assert!(!first.to_string().contains(raw));
    let cache = fs::read_dir(d.path().join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let db = Connection::open(cache).unwrap();
    let payload: String = db
        .query_row("SELECT payload FROM files", [], |row| row.get(0))
        .unwrap();
    assert!(!payload.contains(raw));
    let mut v1 = first["records"][0].clone();
    v1.as_object_mut().unwrap().remove("metadata_v2");
    v1["id"] = json!(legacy);
    db.execute(
        "UPDATE metering SET id=?1,payload=?2,revision=23",
        params![legacy, v1.to_string()],
    )
    .unwrap();
    db.execute_batch("DELETE FROM inventory; DELETE FROM files")
        .unwrap();
    drop(db);
    let unchanged = scan(d.path(), "codex", first["cursor"].as_str(), 5);
    assert_eq!(unchanged["records"], json!([]));
    let replay = scan(d.path(), "codex", None, 5);
    assert_eq!(replay["records"][0]["revision"], 23);
    assert_eq!(replay["records"][0]["id"], alias);
    assert!(!replay.to_string().contains(raw));
    write(100);
    let revised = scan(d.path(), "codex", first["cursor"].as_str(), 5);
    assert_eq!(revised["records"][0]["revision"], 24);
    assert_eq!(revised["records"][0]["id"], alias);
    assert!(!revised.to_string().contains(raw));
    assert_eq!(
        scan(d.path(), "codex", None, 5)["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

fn codex_file(root: &Path, name: &str, events: &[Value]) {
    let dir = root.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let lines = events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(dir.join(format!("rollout-{name}.jsonl")), lines).unwrap();
}

fn standalone(at: i64, input: u64) -> Value {
    let mut row = token(at, input);
    let info = &mut row["payload"]["info"];
    *info = json!({"last_token_usage":info["total_token_usage"]});
    row
}

#[test]
fn mixed_deltas_debit_already_measured_units_without_renumbering_the_journal() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    codex_file(
        base,
        "mix",
        &[
            json!({"type":"session_meta","payload":{"id":"mix"}}),
            token(11, 100),
            standalone(12, 20),
            standalone(13, 30),
            token(14, 180),
            standalone(15, 20),
            token(16, 200),
            token(17, 210),
        ],
    );
    let first = scan(base, "codex", None, 10);
    let rows = first["records"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    let sum = |key: &str| rows.iter().map(|r| r[key].as_u64().unwrap()).sum::<u64>();
    assert_eq!(
        (sum("input"), sum("output"), sum("cache_read")),
        (168, 105, 42)
    );
    assert_eq!(rows[0]["id"], "codex_session:thread-v1:mix:7");
    assert_eq!(rows[0]["input"], 8);
    assert_eq!(rows[1]["id"], "codex_session:thread-v1:mix:6");
    assert_eq!(rows[1]["metadata_v2"]["tokens_known"], false);
    assert!(rows[1]["cost_usd"].is_null());
    assert_eq!(rows[3]["id"], "codex_session:thread-v1:mix:4");
    assert_eq!(rows[3]["input"], 24);

    // Restore one old measurement as it was recorded before this fix.
    // The existing cursor must receive only a revision of that same key.
    let db = Connection::open(
        fs::read_dir(base.join("cache"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap();
    let mut old = rows[3].clone();
    old["input"] = json!(64);
    old["output"] = json!(40);
    old["cache_read"] = json!(16);
    db.execute(
        "UPDATE metering SET payload=?1,revision=12 WHERE id=?2",
        params![old.to_string(), old["id"].as_str().unwrap()],
    )
    .unwrap();
    db.execute_batch("DELETE FROM inventory; UPDATE files SET version='5:old'")
        .unwrap();
    drop(db);
    let next = scan(base, "codex", first["cursor"].as_str(), 10);
    assert_eq!(next["generation"], first["generation"]);
    assert_eq!(next["records"].as_array().unwrap().len(), 1);
    assert_eq!(next["records"][0]["revision"], 13);
    assert_eq!(next["records"][0]["id"], old["id"]);
    assert_eq!(next["records"][0]["input"], 24);
    assert_eq!(
        scan(base, "codex", next["cursor"].as_str(), 10)["records"],
        json!([])
    );
}

#[test]
fn repeated_totals_do_not_erase_already_measured_calls() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let mut other_lane = token(13, 100);
    other_lane["payload"]["rate_limits"] = json!({"limit_id":"other-lane"});
    let mut with_last = token(15, 150);
    with_last["payload"]["info"]["last_token_usage"] =
        standalone(15, 20)["payload"]["info"]["last_token_usage"].clone();
    codex_file(
        base,
        "repeated",
        &[
            json!({"type":"session_meta","payload":{"id":"repeated"}}),
            token(11, 100),
            standalone(12, 30),
            other_lane,
            token(14, 150),
            with_last,
            token(16, 200),
        ],
    );
    let page = scan(base, "codex", None, 10);
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[2]["id"], "codex_session:thread-v1:repeated:3");
    assert_eq!(rows[2]["input"], 16);
    assert_eq!(rows[0]["id"], "codex_session:thread-v1:repeated:5");
    assert_eq!(rows[0]["input"], 24);
    assert_eq!(
        rows.iter()
            .map(|r| r["output"].as_u64().unwrap())
            .sum::<u64>(),
        100
    );
}

#[test]
fn inconsistent_or_overflowing_intermediate_readings_never_create_charges() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let mut conflicting = token(12, 110);
    conflicting["payload"]["info"]["total_token_usage"]["cached_input_tokens"] = json!(100);
    codex_file(
        base,
        "bad",
        &[
            json!({"type":"session_meta","payload":{"id":"bad"}}),
            token(11, 100),
            conflicting,
            standalone(13, 100),
            token(14, 150),
            standalone(15, 4),
            standalone(16, u64::MAX),
            token(17, 200),
            token(18, 220),
        ],
    );
    let page = scan(base, "codex", None, 10);
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for at in [12, 14, 17] {
        let row = rows.iter().find(|r| r["at"] == at).unwrap();
        assert_eq!(row["metadata_v2"]["tokens_known"], false);
        assert!(row["cost_usd"].is_null());
    }
    assert_eq!(rows[0]["input"], 16);
}

#[test]
fn distinct_response_ids_disprove_parent_replay_and_tier_aliases_override_earlier_settings() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let with_response = |at, id| {
        let mut row = token(at, 100);
        row["payload"]["info"]["response_id"] = json!(id);
        row
    };
    codex_file(
        base,
        "parent",
        &[
            json!({"type":"session_meta","payload":{"id":"parent"}}),
            with_response(11, "resp_parent"),
        ],
    );
    codex_file(
        base,
        "child",
        &[
            json!({"type":"session_meta","timestamp":12,"payload":{"id":"child","forked_from_id":"parent"}}),
            json!({"type":"turn_context","payload":{"model":"demo","service_tier":"priority"}}),
            with_response(13, "resp_child"),
            json!({"type":"turn_context","payload":{"serviceTier":"default"}}),
            token(14, 130),
            json!({"type":"turn_context","payload":{"serviceTier":null}}),
            token(15, 160),
        ],
    );
    let page = scan(base, "codex", None, 10);
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2]["id"], "codex_session:thread-v1:child:1");
    assert_ne!(
        rows[2]["metadata_v2"]["request_id"],
        rows[3]["metadata_v2"]["request_id"]
    );
    assert!(!page.to_string().contains("resp_child"));
    assert_eq!(rows[2]["tier"], "priority");
    assert_eq!(rows[1]["id"], "codex_session:thread-v1:child:2");
    assert_eq!(rows[1]["tier"], "default");
    assert_eq!(rows[1]["metadata_v2"]["request_tier"], "default");
    assert!(rows[0]["tier"].is_null());
    assert!(rows[0]["metadata_v2"]["request_tier"].is_null());
}
