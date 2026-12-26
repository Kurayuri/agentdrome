use super::*;

const COPY: &str = ".claude/projects/copy/second.jsonl";

#[test]
fn stronger_completion_can_win_while_a_draft_is_unavailable() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let mut draft = claude("shared", 2);
    draft["message"]["stop_reason"] = Value::Null;
    let path = write(h, CLAUDE, &[draft.clone()]);
    let first = page(h, "claude", &Value::Null);
    fs::write(path, "{").unwrap();
    write(h, COPY, &[claude("shared", 9)]);
    let next = page(h, "claude", &first["cursor"]);
    assert_eq!(next["coverage"], "partial");
    assert_eq!(next["records"][0]["output"], 9);
    assert_eq!(next["records"][0]["revision"], 2);
    write(h, CLAUDE, &[draft]);
    let clean = page(h, "claude", &next["cursor"]);
    assert_eq!(clean["deferred"], 0);
    assert_eq!(clean["records"], json!([]));
}

#[test]
fn torn_copy_does_not_resolve_an_equal_rank_conflict_or_block_independent_rows() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let a = write(h, CLAUDE, &[claude("shared", 8), claude("other", 3)]);
    let published = page(h, "claude", &Value::Null);
    let b = write(h, COPY, &[claude("shared", 1)]);
    let conflict = page(h, "claude", &published["cursor"]);
    assert_eq!(conflict["records"], json!([]));
    assert_eq!(conflict["coverage"], "partial");

    fs::write(a, format!("{}\n{{", claude("other", 4))).unwrap();
    let torn = page(h, "claude", &published["cursor"]);
    assert_eq!(torn["coverage"], "partial");
    assert_eq!(torn["records"].as_array().unwrap().len(), 1);
    assert_eq!(torn["records"][0]["id"], "session:other");
    assert_eq!(torn["records"][0]["revision"], 2);
    assert_eq!(page(h, "claude", &published["cursor"]), torn);
    write(h, CLAUDE, &[claude("shared", 8), claude("other", 4)]);
    let restored = page(h, "claude", &torn["cursor"]);
    assert_eq!(restored["records"], json!([]));
    assert_eq!(restored["coverage"], "partial");
    fs::remove_file(b).unwrap();
    let resolved = page(h, "claude", &restored["cursor"]);
    assert_eq!(resolved["deferred"], 0);
    assert_eq!(resolved["records"], json!([]));
    let history = page(h, "claude", &Value::Null);
    let original = &history["records"][0];
    assert_eq!(original["id"], "session:shared");
    assert_eq!(original["revision"], 1);
    assert_eq!(original["output"], 8);
}

#[test]
fn torn_tail_cannot_select_one_of_two_conflicting_rows_in_the_same_file() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let path = write(h, CLAUDE, &[claude("shared", 8), claude("shared", 1)]);
    let first = page(h, "claude", &Value::Null);
    assert_eq!(first["records"], json!([]));
    fs::write(&path, "").unwrap();
    let empty = page(h, "claude", &first["cursor"]);
    assert_eq!(empty["coverage"], "partial");
    fs::write(path, format!("{}\n{{", claude("shared", 1))).unwrap();
    let torn = page(h, "claude", &first["cursor"]);
    assert_eq!(torn["records"], json!([]));
    assert_eq!(torn["coverage"], "partial");
    write(h, CLAUDE, &[claude("shared", 1)]);
    let fixed = page(h, "claude", &torn["cursor"]);
    assert_eq!(fixed["records"][0]["revision"], 1);
    assert_eq!(fixed["records"][0]["output"], 1);
    assert_eq!(fixed["deferred"], 0);
}

#[test]
fn failed_replay_keeps_disputed_ids_until_the_source_can_be_checked() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let header = json!({"sessionId":"x"});
    let a = write(h, GEMINI, &[header.clone(), gemini("shared", 8)]);
    let first = page(h, "gemini", &Value::Null);
    let copy = ".gemini/tmp/b/chats/session-copy.jsonl";
    write(h, copy, &[header.clone(), gemini("shared", 1)]);
    assert_eq!(page(h, "gemini", &first["cursor"])["coverage"], "partial");

    fs::write(a, format!("{header}\n{{")).unwrap();
    write(
        h,
        copy,
        &[header.clone(), gemini("shared", 1), gemini("new", 3)],
    );
    let broken = page(h, "gemini", &first["cursor"]);
    assert_eq!(broken["records"].as_array().unwrap().len(), 1);
    assert_eq!(broken["records"][0]["id"], "gemini_session:x:new");
    assert_eq!(broken["coverage"], "partial");
    assert_eq!(page(h, "gemini", &first["cursor"]), broken);
    write(h, GEMINI, &[header, gemini("shared", 1)]);
    let resolved = page(h, "gemini", &broken["cursor"]);
    assert_eq!(resolved["records"][0]["id"], "gemini_session:x:shared");
    assert_eq!(resolved["records"][0]["revision"], 2);
    assert_eq!(resolved["deferred"], 0);
    assert_eq!(page(h, "gemini", &resolved["cursor"])["records"], json!([]));
}

#[test]
fn unreadable_gemini_successor_cannot_promote_a_disputed_frozen_copy() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let frozen = ".gemini/tmp/sample/chats/session-x.json";
    let copy = ".gemini/tmp/copy/chats/session-copy.json";
    let doc = |n| json!({"sessionId":"x","messages":[gemini("shared", n)]});
    write(h, frozen, &[doc(8)]);
    write(h, copy, &[doc(1)]);
    let first = page(h, "gemini", &Value::Null);
    assert_eq!(first["records"], json!([]));
    fs::write(h.join(GEMINI), "{").unwrap();
    let broken = page(h, "gemini", &first["cursor"]);
    assert_eq!(broken["coverage"], "partial");
    assert_eq!(broken["records"], json!([]));
    assert_eq!(page(h, "gemini", &first["cursor"]), broken);
    let mut missing = gemini("shared", 8);
    missing["tokens"]["cached"] = Value::Null;
    write(h, GEMINI, &[json!({"sessionId":"x"}), missing]);
    assert_eq!(page(h, "gemini", &first["cursor"]), broken);
    write(h, GEMINI, &[json!({"sessionId":"x"}), gemini("shared", 5)]);
    let fixed = page(h, "gemini", &broken["cursor"]);
    assert_eq!(fixed["records"][0]["revision"], 1);
    assert_eq!(fixed["records"][0]["output"], 9);
    assert_eq!(fixed["deferred"], 0);
}

#[cfg(unix)]
#[test]
fn inaccessible_subtree_does_not_mask_confirmed_removal_in_another_directory() {
    use std::os::unix::fs::symlink;
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let a = write(h, CLAUDE, &[claude("held", 8)]);
    let b = write(h, ".claude/projects/remove/log.jsonl", &[claude("free", 7)]);
    write(h, COPY, &[claude("held", 1), claude("free", 2)]);
    let first = page(h, "claude", &Value::Null);
    assert_eq!(first["records"], json!([]));
    let dir = a.parent().unwrap();
    let hidden = h.join("hidden");
    fs::rename(dir, &hidden).unwrap();
    symlink(&hidden, dir).unwrap();
    fs::remove_file(b).unwrap();
    let partial = page(h, "claude", &first["cursor"]);
    assert_eq!(partial["coverage"], "partial");
    assert_eq!(partial["records"].as_array().unwrap().len(), 1);
    assert_eq!(partial["records"][0]["id"], "session:free");
    assert_eq!(page(h, "claude", &first["cursor"]), partial);
    fs::remove_file(dir).unwrap();
    let finished = page(h, "claude", &partial["cursor"]);
    assert_eq!(finished["records"][0]["id"], "session:held");
    assert_eq!(finished["records"][0]["revision"], 1);
    assert_eq!(finished["deferred"], 0);
}

#[test]
fn pre_upgrade_stamps_rescan_without_replacing_the_epoch_or_reissuing_known_rows() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    write(h, CLAUDE, &[claude("old", 3)]);
    let first = page(h, "claude", &Value::Null);
    let path = write(h, CLAUDE, &[claude("old", 3), claude("new", 7)]);
    let db = fs::read_dir(h.join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let db = Connection::open(db).unwrap();
    db.execute_batch("DROP TABLE extra_paths; DROP TABLE extra_gaps;")
        .unwrap();
    let legacy = files::stamp(&path).unwrap();
    db.execute("UPDATE extra_files SET stamp=?1", [&legacy])
        .unwrap();
    let next = page(h, "claude", &first["cursor"]);
    assert_eq!(next["generation"], first["generation"]);
    assert_eq!(next["records"].as_array().unwrap().len(), 1);
    assert_eq!(next["records"][0]["id"], "session:new");
    assert_eq!(next["records"][0]["revision"], 1);
    let stamp: String = db
        .query_row("SELECT stamp FROM extra_files", [], |r| r.get(0))
        .unwrap();
    assert_ne!(stamp, legacy);
    assert_eq!(page(h, "claude", &next["cursor"])["records"], json!([]));
}
