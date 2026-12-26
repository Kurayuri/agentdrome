use super::*;
use crate::{ledger::Entry, query};

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    let insert = |node: &str, rank: u8, metric: Value| {
        let entry = Entry {
            node: node.to_owned(),
            rank,
            native_history: false,
            metric: serde_json::from_value(metric).unwrap(),
        };
        entry.validate().unwrap();
        entry.write(&db).unwrap();
    };
    for (id, at, rank, source) in [
        ("daily", 1, 2, "import"),
        ("hidden", 2, 0, "codex_session"),
        ("gateway:native", 2, 0, "gateway"),
        ("historical", 33, 1, "gateway"),
        ("session", 35, 0, "codex_session"),
        ("proxy", 36, 1, "proxy"),
        ("detail", 999, 0, "codex_session"),
    ] {
        let mut row = json!({"id":id,"app":"codex","provider":"local","source":source,
            "at":at,"model":"m","input":1,"output":1,"status_code":200});
        if id == "daily" {
            row["end"] = json!(30);
            row["requests"] = json!(17);
        }
        insert("a", rank, json!({"usage":row}));
    }
    for (node, app) in [("a", "codex"), ("a", "agy"), ("b", "codex")] {
        insert(
            node,
            0,
            json!({"quota":{"id":"private-sample","at":11,
            "app":app,"provider":"native","status":"timeout","metrics":[]}}),
        );
    }
    db
}

#[test]
fn reports_match_each_channel_and_stored_daily_rows_are_not_request_counts() {
    let db = fixture();
    let filter = json!({"node":"a","app":"codex"});
    let result = read(&db, filter.clone()).unwrap();
    let rows = result["items"].as_array().unwrap();
    let find = |source: &str, channel: &str| {
        rows.iter()
            .find(|r| r["source"] == source && r["channel"] == channel)
            .unwrap()
    };
    let session = find("codex_session", "sessions");
    assert_eq!(session["raw_rows"], 3);
    assert_eq!(session["first_at"], 2);
    assert_eq!(session["last_at"], 999);
    assert_eq!(session["excluded_rows"], 2);
    assert_eq!(find("import", "sessions")["daily_rows"], 1);
    assert_eq!(find("native", "quota")["observations"], 1);
    assert_eq!(find("gateway", "sessions")["rank"], 1);
    assert_eq!(find("gateway", "gateway")["visible_rows"], 1);
    assert!(!result.to_string().contains("private-sample"));
    for channel in ["gateway", "sessions", "quota"] {
        let mut history = filter.clone();
        let quota = channel == "quota";
        if !quota {
            history["channel"] = json!(channel);
        }
        let actual = query::history(&db, &serde_json::from_value(history).unwrap(), quota).unwrap();
        let reported: usize = rows
            .iter()
            .filter(|r| r["channel"] == channel)
            .map(|r| r["visible_rows"].as_u64().unwrap() as usize)
            .sum();
        assert_eq!(
            reported,
            actual[if quota { "observations" } else { "records" }]
                .as_array()
                .unwrap()
                .len()
        );
    }
}

#[test]
fn source_filters_apply_after_legacy_exclusions_and_keep_gateway_separate() {
    let db = fixture();
    let select = |filter| {
        let filter = serde_json::from_value(filter).unwrap();
        query::history(&db, &filter, false).unwrap()["records"].clone()
    };
    // "hidden" is covered by a day, "session" by a successful proxy.
    let visible = select(json!({"source":"codex_session"}));
    assert_eq!(visible.as_array().unwrap().len(), 1);
    assert_eq!(visible[0]["id"], "detail");
    assert_eq!(select(json!({"source":"gateway"}))[0]["id"], "historical");
    assert_eq!(
        select(json!({"source":"gateway","channel":"gateway"}))[0]["id"],
        "gateway:native"
    );
    assert_eq!(
        select(json!({"source":"codex_session","channel":"gateway"})),
        json!([])
    );

    for (id, source) in [("turn", "grok_session"), ("gateway:turn", "gateway")] {
        let row = json!({"id":id,"app":"grokbuild","provider":"local","source":source,
            "at":33,"model":"g","input":2,"output":4});
        ledger::ingest(&db, "a", "grokbuild", true, json!({"records":[row]})).unwrap();
    }
    let filter = serde_json::from_value(json!({"app":"grokbuild"})).unwrap();
    let total = query::summary(&db, &filter, true).unwrap();
    assert_eq!(total["requests"], 1);
    assert_eq!(total["prompt_model_groups"], 1);
    let report = read(&db, json!({"app":"grokbuild"})).unwrap();
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items[0].get("request_unit").is_none());
    assert_eq!(items[1]["request_unit"], "prompt_model");
    assert_eq!(items[1]["proxy_matching"], "aggregate_only");
    let counts = &query::reconcile(&db, &filter).unwrap()["counts"];
    assert_eq!(counts["linked"], 0);
    assert_eq!(counts["no_session_id"], 1);
    assert_eq!(counts["no_gateway_id"], 1);
}

#[test]
fn narrower_range_does_not_revive_covered_rows_or_split_a_day() {
    let db = fixture();
    let range = read(&db, json!({"node":"a","app":"codex","from":2,"to":11})).unwrap();
    let items = range["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["channel"], "gateway");
    assert_eq!(items[1]["excluded_rows"], 1);
    let full = read(&db, json!({})).unwrap();
    let mut pages = vec![];
    for page in 0..4 {
        let response = read(&db, json!({"offset":page*2,"limit":2})).unwrap();
        pages.extend(response["items"].as_array().unwrap().clone());
        assert_eq!(response["has_more"], page != 3);
        assert_eq!(full["stamp"], response["stamp"]);
    }
    assert_eq!(full["items"], json!(pages));
    for invalid in [
        json!({"limit":0}),
        json!({"offset":-1}),
        json!({"from":11,"to":11}),
        json!({"unknown":true}),
    ] {
        assert!(read(&db, invalid).is_err());
    }
}
