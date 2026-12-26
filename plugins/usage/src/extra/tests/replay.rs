use super::*;

const ACTIVE: &str = ".grok/sessions/demo/s/updates.jsonl";
const ARCHIVED: &str = ".grok/archived_sessions/demo/s/updates.jsonl";

#[test]
fn uncertain_gemini_operations_never_erase_a_turn_or_publish_a_guess() {
    for invalid in [
        json!({"$rewindTo":"missing"}),
        json!({"$rewindTo":null}),
        json!({"$set":null}),
        json!({"$set":[]}),
        json!({"$set":{"messages":null}}),
        json!({"id":"m","tokens":{"output":7}}),
        json!({"id":"m","type":null}),
        json!({"id":"m","type":"user"}),
        json!({"$set":{"messages":[]},"$rewindTo":"m"}),
    ] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let header = json!({"sessionId":"s"});
        write(
            root,
            GEMINI,
            &[header.clone(), gemini("m", 2), invalid.clone()],
        );
        write(
            root,
            ".gemini/tmp/sample/chats/session-other.json",
            &[json!({"sessionId":"other","messages":[gemini("ok",5)]})],
        );
        let before = page(root, "gemini", &Value::Null);
        assert_eq!(before["coverage"], "partial", "{invalid}");
        assert_eq!(before["records"].as_array().unwrap().len(), 1);
        assert_eq!(before["records"][0]["id"], "gemini_session:other:ok");
        write(
            root,
            GEMINI,
            &[header, gemini("m", 2), json!({"$set":{"summary":PRIVATE}})],
        );
        let repaired = page(root, "gemini", &before["cursor"]);
        assert_eq!(repaired["deferred"], 0);
        assert_eq!(repaired["records"][0]["id"], "gemini_session:s:m");
        assert_eq!(repaired["records"][0]["revision"], 1);
    }
}

fn turn(prompt: &str, timestamp: i64, models: &[(&str, u64)]) -> Value {
    let mut snapshots = json!({});
    for &(name, output) in models {
        snapshots[name] = json!({"inputTokens":20,"outputTokens":output,"cachedReadTokens":3});
    }
    json!({"method":"_x.ai/session/update","timestamp":timestamp,"params":{"update":{
        "sessionUpdate":"turn_completed","prompt_id":prompt,"text":PRIVATE,
        "usage":{"modelUsage":snapshots}}}})
}

#[test]
fn inconsistent_grok_turns_do_not_mix_models_across_snapshots() {
    for split in [false, true] {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let first = turn("x", TIME, &[("a", 10), ("b", 20)]);
        let second = turn("x", TIME + 2000, &[("a", 12)]);
        let independent = turn("xy", TIME, &[("a", 1)]);
        if split {
            write(root, ARCHIVED, std::slice::from_ref(&first));
            write(root, ACTIVE, &[independent.clone(), second]);
        } else {
            write(root, ACTIVE, &[first.clone(), independent.clone(), second]);
        }
        let pending = page(root, "grokbuild", &Value::Null);
        assert_eq!(pending["coverage"], "partial");
        assert_eq!(pending["records"].as_array().unwrap().len(), 1);
        assert_eq!(pending["records"][0]["id"], "grok_session:s:xy:a");
        assert_eq!(pending, page(root, "grokbuild", &Value::Null));
        write(
            root,
            ACTIVE,
            &[
                independent,
                first,
                turn("x", TIME + 3000, &[("b", 21), ("a", 12)]),
            ],
        );
        let fixed = page(root, "grokbuild", &pending["cursor"]);
        assert_eq!(fixed["deferred"], 0);
        let rows = fixed["records"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter()
                .map(|row| row["output"].as_u64().unwrap())
                .sum::<u64>(),
            33
        );
        assert_eq!(
            page(root, "grokbuild", &fixed["cursor"])["records"],
            json!([])
        );
    }
}

#[test]
fn a_changed_model_set_cannot_double_a_previously_published_prompt() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        ACTIVE,
        &[turn("p", TIME, &[("grok:a", 10), ("b", 20)])],
    );
    let initial = page(root, "grokbuild", &Value::Null);
    assert_eq!(initial["records"].as_array().unwrap().len(), 2);
    write(
        root,
        ACTIVE,
        &[turn("p", TIME + 2000, &[("grok:a", 12), ("c", 22)])],
    );
    let partial = page(root, "grokbuild", &initial["cursor"]);
    assert_eq!(partial["coverage"], "partial");
    assert_eq!(partial["records"], json!([]));
    assert_eq!(
        page(root, "grokbuild", &Value::Null)["records"],
        initial["records"]
    );
    write(
        root,
        ACTIVE,
        &[turn("p", TIME + 3000, &[("grok:a", 12), ("b", 22)])],
    );
    let fixed = page(root, "grokbuild", &partial["cursor"]);
    assert_eq!(fixed["deferred"], 0);
    let records = fixed["records"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|r| r["revision"] == 2));
}

#[test]
fn removal_of_an_incompatible_archive_unblocks_the_entire_turn() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write(root, ACTIVE, &[turn("p", TIME, &[("a", 1), ("b", 2)])]);
    let other = write(root, ARCHIVED, &[turn("p", TIME + 2000, &[("c", 3)])]);
    let pending = page(root, "grokbuild", &Value::Null);
    assert_eq!(pending["coverage"], "partial");
    assert_eq!(pending["records"], json!([]));
    fs::remove_file(other).unwrap();
    let repaired = page(root, "grokbuild", &pending["cursor"]);
    assert_eq!(repaired["deferred"], 0);
    assert_eq!(repaired["records"].as_array().unwrap().len(), 2);
}

#[test]
fn same_timestamp_disagreement_or_missing_counters_do_not_split_a_turn() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let first = turn("p", TIME, &[("a", 10), ("b", 20)]);
    let other = turn("p", TIME, &[("a", 10), ("b", 22)]);
    let mut missing = turn("q", TIME, &[("a", 1), ("b", 3)]);
    missing["params"]["update"]["usage"]["modelUsage"]["a"]["inputTokens"] = Value::Null;
    write(root, ACTIVE, &[first.clone(), other, missing]);
    let pending = page(root, "grokbuild", &Value::Null);
    assert_eq!(pending["coverage"], "partial");
    assert_eq!(pending["records"], json!([]));
    write(
        root,
        ACTIVE,
        &[first, turn("p", TIME + 1, &[("a", 2), ("b", 11)])],
    );
    let fixed = page(root, "grokbuild", &pending["cursor"]);
    assert_eq!(fixed["deferred"], 0);
    assert_eq!(fixed["records"].as_array().unwrap().len(), 2);
}

#[test]
fn temporary_damage_is_not_removal_of_a_conflicting_model_set() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write(root, ACTIVE, &[turn("p", TIME, &[("a", 1)])]);
    let other = write(root, ARCHIVED, &[turn("p", TIME + 2000, &[("b", 2)])]);
    let pending = page(root, "grokbuild", &Value::Null);
    assert_eq!(pending["records"], json!([]));
    fs::write(&other, "{").unwrap();
    let torn = page(root, "grokbuild", &pending["cursor"]);
    assert_eq!(torn["coverage"], "partial");
    assert_eq!(torn["records"], json!([]));
    fs::remove_file(other).unwrap();
    let repaired = page(root, "grokbuild", &torn["cursor"]);
    assert_eq!(repaired["deferred"], 0);
    assert_eq!(repaired["records"].as_array().unwrap().len(), 1);
}
