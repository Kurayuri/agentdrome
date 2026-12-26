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
