use super::*;
use crate::{handle, ledger, snapshot};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use std::fs;
use tempfile::tempdir;

fn fixture(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn request(input: Value, phase: Phase, preview: Option<Value>) -> Call {
    Call {
        capability: "telemetry.import".into(),
        node: "new".into(),
        local_node: "new".into(),
        app: String::new(),
        instance: "default".into(),
        input,
        phase,
        preview,
        hub_id: None,
        role: Default::default(),
    }
}

fn ledger_db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    ledger::init(&db).unwrap();
    db
}

const CLIENT:&str = "
CREATE TABLE proxy_request_logs(app_type TEXT,request_id TEXT,created_at INTEGER,model TEXT,
input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT,last_collector TEXT,data_source TEXT,status_code INTEGER);
INSERT INTO proxy_request_logs VALUES
 ('codex','overlap',86402,'m',20,5,'11.22','cc-switch','codex_session',200),
 ('codex','old',60,'m',25,5,'1.01','cc-switch','codex_session',200),
 ('codex','nearby',200000,'x',90,10,'2.02','cc-switch','codex_session',200),
 ('codex','proxy',200100,'x',90,10,'3.03','cc-switch','proxy',200);
CREATE TABLE usage_daily_rollups(date TEXT,app_type TEXT,model TEXT,request_count INTEGER,
 input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT);
INSERT INTO usage_daily_rollups VALUES ('1970-01-02','codex','x',7,777,77,'7.77');";

#[test]
fn real_and_text_costs_survive_preview_apply_and_reimport() {
    let dir = tempdir().unwrap();
    let old = dir.path().join("snapshot.db");
    fixture(
        &old,
        "CREATE TABLE proxy_request_logs(app_type TEXT,request_id TEXT,created_at INTEGER,
             input_tokens INTEGER,output_tokens INTEGER,total_cost_usd,avg_latency_ms);
        INSERT INTO proxy_request_logs VALUES
          ('codex','real',1,1,2,0.000001,0.0000125),
          ('codex','precise',2,1,2,0.01234567890123456,11),
          ('codex','text',3,1,2,'1.2300','1.23456789012345678E+1'),
          ('codex','tiny',4,1,2,'10.0e-19',NULL),
          ('codex','large',5,1,2,'+0001.5e2','0e-12'),
          ('codex','free',6,1,2,0,NULL),
          ('codex','unknown',7,1,2,NULL,NULL);",
    );
    let input = json!({"sources":[{"path":old}]});
    let mut ctx = Context::for_test(dir.path().join("state"));
    for round in 0..2 {
        let preview = handle(&mut ctx, &request(input.clone(), Phase::Preview, None)).unwrap();
        let commit = request(input.clone(), Phase::Apply, Some(preview.clone()));
        let result = handle(&mut ctx, &commit).unwrap();
        assert_eq!(result["receipt"], preview["receipt"]);
        assert_eq!(result["inserted"], if round == 0 { 7 } else { 0 });
        assert_eq!(result["duplicates"], if round == 0 { 0 } else { 7 });
        assert_eq!(result["after"]["requests"], 7);
        assert_eq!(result["after"]["unknown_requests"], 1);
        assert_eq!(result["after"]["recorded_usd"], "151.242346678901234561");
    }
    let db = Connection::open(dir.path().join("state/ledger.db")).unwrap();
    let history = query::history(&db, &Filter::default(), false).unwrap();
    let rows = &history["records"];
    assert_eq!(rows[1]["cost_usd"], "0");
    assert_eq!(rows[2]["cost_usd"], "150");
    assert_eq!(rows[2]["avg_latency_ms"], "0");
    assert_eq!(rows[3]["cost_usd"], "0.000000000000000001");
    assert_eq!(rows[4]["cost_usd"], "1.2300");
    assert_eq!(rows[4]["avg_latency_ms"], "12.3456789012345678");
    assert_eq!(rows[5]["cost_usd"], "0.01234567890123456");
    assert_eq!(rows[6]["cost_usd"], "0.000001");
    assert_eq!(rows[6]["avg_latency_ms"], "0.0000125");
}

#[test]
fn invalid_costs_and_timings_cannot_be_rounded_into_a_legacy_import() {
    let dir = tempdir().unwrap();
    let old = dir.path().join("snapshot.db");
    fixture(
        &old,
        "CREATE TABLE proxy_request_logs(app_type TEXT,request_id TEXT,created_at INTEGER,
             input_tokens INTEGER,output_tokens INTEGER,total_cost_usd,avg_latency_ms);
         INSERT INTO proxy_request_logs VALUES ('agy','x',1,1,2,1,1);",
    );
    let state = dir.path().join("state");
    let mut ctx = Context::for_test(state.clone());
    let preview = request(json!({"sources":[{"path":old}]}), Phase::Preview, None);
    for value in [
        "'1e-19'",
        "1e-19",
        "'1.000000000000000001e-1'",
        "'1e2147483647'",
        "'1e-2147483648'",
        "'1e99999999999999999999'",
        "'1.2.3e2'",
        "'e1'",
        "'-1e-6'",
        "'NaN'",
        "1e999",
        "x'3132'",
    ] {
        fixture(
            &old,
            &format!("UPDATE proxy_request_logs SET total_cost_usd={value}"),
        );
        assert!(handle(&mut ctx, &preview).is_err(), "{value}");
    }
    fixture(
        &old,
        "UPDATE proxy_request_logs SET total_cost_usd=1, avg_latency_ms='1e-19'",
    );
    assert!(handle(&mut ctx, &preview).is_err());
    assert!(!state.exists());
}

#[test]
fn import_preview_maps_both_supplement_ids_without_disclosing_the_response() {
    let dir = tempdir().unwrap();
    let client = dir.path().join("client.db");
    let legacy = "codex_session:thread-v1:s:usage:resp_private";
    let modern = ledger::public_id(legacy);
    fixture(
        &client,
        &format!(
            "{CLIENT}
        DELETE FROM usage_daily_rollups;
        DELETE FROM proxy_request_logs WHERE request_id<>'old';
        UPDATE proxy_request_logs SET request_id='{legacy}';
        INSERT INTO proxy_request_logs SELECT app_type,'{modern}',created_at,model,
        input_tokens,output_tokens,total_cost_usd,last_collector,data_source,status_code
        FROM proxy_request_logs;"
        ),
    );
    let response = import(
        &ledger_db(),
        "new",
        json!({"sources":[{"path":client}],"review":"all"}),
        true,
    )
    .unwrap();
    assert_eq!(response["inserted"], 1);
    assert_eq!(response["duplicates"], 1);
    assert_eq!(response["mappings"]["items"][0]["sample_id"], modern);
    assert!(!response.to_string().contains("resp_private"));
}

#[test]
fn stable_mapping_and_conflict_pages_cover_whole_batch_and_replay() {
    let dir = tempdir().unwrap();
    let client = dir.path().join("client.db");
    let center = dir.path().join("server.db");
    fixture(&client, CLIENT);
    fixture(&center, include_str!("../tests/v3.sql"));
    let copies = [
        (&client, fs::read(&client).unwrap()),
        (&center, fs::read(&center).unwrap()),
    ];
    let input = json!({"sources":[
        {"path":client,"node":"new","utc_offset_minutes":0},
        {"path":center,"node_map":{"uuid-a":"new","unused":"other"}}
    ],"limit":1});
    let db = ledger_db();
    let first = import(&db, "somewhere", input.clone(), false).unwrap();
    assert_eq!(first["sources"][0]["source_index"], 2);
    assert_eq!(first["sources"][0]["day_boundaries"]["source_utc"], 1);
    assert_eq!(first["sources"][0]["unused_node_mappings"], 1);
    assert_eq!(first["sources"][1]["source_index"], 1);
    assert_eq!(first["sources"][1]["day_boundaries"]["fixed_offset"], 1);
    assert_eq!(first["sources"][1]["outcomes"]["conflicts"], 1);
    assert_eq!(first["mappings"]["total"], 4);
    assert_eq!(first["mappings"]["items"][0]["mode"], "node_map");
    assert_eq!(first["mappings"]["items"][0]["source_node"], "uuid-a");
    assert_eq!(first["mappings"]["items"][0]["node"], "new");
    assert_eq!(first["mappings"]["next_offset"], 1);
    assert_eq!(first["observations_before"], 0);
    assert_eq!(first["observations"], 1);
    assert_eq!(first["inserted"], 7);
    assert_eq!(first["verified"], 7);
    assert_eq!(first["conflicts"], 1);
    let evidence = &first["decisions"]["items"][0];
    assert_eq!(evidence["source_index"], 1);
    assert_eq!(evidence["reason"], "lower_priority_disagreement");
    assert_eq!(evidence["prior"]["cost_usd"], "0.1");
    assert_eq!(evidence["incoming"]["cost_usd"], "11.22");
    assert!(
        evidence["changed_fields"]
            .as_array()
            .unwrap()
            .contains(&json!("cost_usd"))
    );
    assert_eq!(first["excluded"], 3);
    assert_eq!(first["after"]["cost_usd"], "3.13");
    assert_eq!(first["after"]["requests"], 6);
    assert!(!first.to_string().contains("NOT_FOR_EXPORT"));
    let mut repeat = input.clone();
    repeat["mapping_offset"] = json!(2);
    repeat["excluded_offset"] = json!(1);
    repeat["review"] = json!("duplicates");
    repeat["offset"] = json!(1);
    let old = ledger::stamp(&db).unwrap();
    let replay = import(&db, "somewhere", repeat, false).unwrap();
    assert_eq!(replay["mappings"]["items"][0]["mode"], "unused");
    assert_eq!(replay["decisions"]["total"], 7);
    assert_eq!(replay["decisions"]["next_offset"], 2);
    assert_eq!(replay["decisions"]["items"][0]["reason"], "same_value");
    assert_eq!(replay["excluded_rows"]["next_offset"], 2);
    assert_eq!(replay["inserted"], 0);
    assert_eq!(replay["verified"], 7);
    assert_eq!(replay["observations_before"], 1);
    assert_eq!(replay["before"], first["after"]);
    assert_eq!(replay["after"], first["after"]);
    assert_eq!(ledger::stamp(&db).unwrap(), old);
    for (path, bytes) in copies {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn explanations_survive_restore_with_no_sources_and_native_ingest_continues() {
    let dir = tempdir().unwrap();
    let client = dir.path().join("client.db");
    let center = dir.path().join("server.db");
    fixture(&client, CLIENT);
    fixture(&center, include_str!("../tests/v3.sql"));
    let db = ledger_db();
    let local = json!({"sources":[{"path":client,"utc_offset_minutes":0}]});
    let central = json!({"sources":[{"path":center,"node_map":{"uuid-a":"new"}}]});
    import(&db, "new", local, false).unwrap();
    let result = import(&db, "new", central, false).unwrap();
    assert_eq!(result["updated"], 1);
    assert_eq!(result["decisions"]["items"][0]["reason"], "higher_priority");
    assert_eq!(
        result["decisions"]["items"][0]["prior"]["cost_usd"],
        "11.22"
    );
    assert_eq!(
        result["decisions"]["items"][0]["incoming"]["cost_usd"],
        "0.1"
    );
    let full = exclusions(&db, json!({"app":"codex","node":"new"})).unwrap();
    assert_eq!(full["items"], result["excluded_rows"]["items"]);
    assert_eq!(full["items"][0]["reason"], "proxy_match_600s");
    assert_eq!(full["items"][0]["witness"]["id"], "proxy");
    assert_eq!(full["items"][1]["reason"], "higher_priority_overlap");
    assert_eq!(full["items"][1]["witness"]["id"], "overlap");
    assert_eq!(full["items"][2]["reason"], "covered_by_day");
    assert_eq!(full["items"][2]["witness"]["end"], 86400);
    assert_eq!(
        exclusions(&db, json!({"offset":2,"limit":1})).unwrap()["items"][0],
        full["items"][2]
    );
    assert_eq!(
        exclusions(&db, json!({"node":"unrelated"})).unwrap()["items"],
        json!([])
    );
    assert_eq!(
        exclusions(&db, json!({"to":86400})).unwrap()["items"],
        json!([full["items"][2]])
    );
    assert!(exclusions(&db, json!({"limit":101})).is_err());
    let backup = snapshot::export(&db, json!({})).unwrap();
    drop(db);
    drop(dir);
    let restored = ledger_db();
    snapshot::restore(&restored, json!({"page":backup})).unwrap();
    assert_eq!(
        exclusions(&restored, json!({})).unwrap()["items"],
        full["items"]
    );
    assert_eq!(
        query::summary(&restored, &Filter::default(), false).unwrap(),
        result["after"]
    );
    let added = ledger::ingest(
        &restored,
        "new",
        "codex",
        false,
        json!({"records":[{
            "id":"fresh","at":300000,"app":"codex","model":"m","provider":"p","input":1,"output":1,
            "source":"codex_session","cost_kind":"unknown"
        }]}),
    )
    .unwrap();
    assert_eq!(added["inserted"], 1);
    let next = query::summary(&restored, &Filter::default(), false).unwrap();
    assert_eq!(next["requests"], 7);
    assert_eq!(next["cost_usd"], result["after"]["cost_usd"]);
    assert_eq!(next["unknown_requests"], 1);
}

#[test]
fn off_page_drift_and_bad_tail_roll_back_entire_batch_then_retry() {
    let dir = tempdir().unwrap();
    let first = dir.path().join("first.db");
    let second = dir.path().join("second.db");
    fixture(&first, include_str!("../tests/v3.sql"));
    fixture(&second, CLIENT);
    let input = json!({"sources":[{"path":first,"node_map":{"uuid-a":"new"}},{"path":second,"utc_offset_minutes":0}],"review":"all","limit":1});
    let state = dir.path().join("state");
    let mut ctx = Context::for_test(state.clone());
    let preview = handle(&mut ctx, &request(input.clone(), Phase::Preview, None)).unwrap();
    assert!(!state.exists());
    assert_eq!(preview["decisions"]["items"][0]["source_index"], 1);
    fixture(
        &second,
        "UPDATE proxy_request_logs SET total_cost_usd='99' WHERE request_id='nearby'",
    );
    let stale = request(input.clone(), Phase::Apply, Some(preview));
    assert!(handle(&mut ctx, &stale).is_err());
    fixture(
        &second,
        "UPDATE proxy_request_logs SET request_id='gateway:reserved' WHERE request_id='nearby'",
    );
    assert!(handle(&mut ctx, &stale).is_err());
    {
        let db = Connection::open(state.join("ledger.db")).unwrap();
        assert_eq!(snapshot::export(&db, json!({})).unwrap()["total"], 0);
    }
    fixture(
        &second,
        "UPDATE proxy_request_logs SET request_id='nearby' WHERE request_id='gateway:reserved'",
    );
    let fresh = handle(&mut ctx, &request(input.clone(), Phase::Preview, None)).unwrap();
    let retry = request(input, Phase::Apply, Some(fresh.clone()));
    let accepted = handle(&mut ctx, &retry).unwrap();
    assert_eq!(accepted["receipt"], fresh["receipt"]);
    assert_eq!(accepted["inserted"], 7);
    assert_eq!(accepted["after"]["cost_usd"], "3.13");
}

#[test]
fn quota_conflicts_are_visible_and_generated_columns_do_not_enter_reports() {
    let dir = tempdir().unwrap();
    let central = dir.path().join("server.db");
    let local = dir.path().join("quota.db");
    fixture(&central, include_str!("../tests/v3.sql"));
    fixture(&local,"
    CREATE TABLE quota_observations(observation_id TEXT,app_type TEXT,provider_id TEXT,sampled_at INTEGER);
    CREATE TABLE quota_metrics(observation_id TEXT,metric_key TEXT,metric_label TEXT,utilization_percent REAL,
        used REAL,remaining REAL,total REAL,unit TEXT,resets_at INTEGER);
    INSERT INTO quota_observations VALUES('o1','agy','q',12);
    INSERT INTO quota_metrics VALUES('o1','week','Weekly',82.0,NULL,NULL,NULL,NULL,600);");
    fixture(
        &central,
        "INSERT INTO quota_metrics VALUES('uuid-a','o1','day','Daily',8.0,NULL,NULL,NULL,NULL,600)",
    );
    fixture(
        &local,
        "INSERT INTO quota_metrics VALUES('o1','day','Daily',8.0,NULL,NULL,NULL,NULL,600)",
    );
    let db = ledger_db();
    let request = json!({"sources":[{"path":central,"node_map":{"uuid-a":"new"}},{"path":local}]});
    let check = import(&db, "new", request.clone(), false).unwrap();
    let conflict = &check["decisions"]["items"][0];
    assert_eq!(conflict["incoming"]["sample"]["percent"], 82.0);
    assert_eq!(conflict["prior"]["sample"]["percent"], 35.0);
    assert_eq!(check["observations"], 1);
    fixture(&local,"ALTER TABLE quota_metrics RENAME COLUMN metric_label TO private_value;
        ALTER TABLE quota_metrics ADD COLUMN metric_label TEXT GENERATED ALWAYS AS (private_value) VIRTUAL;");
    assert!(import(&db, "new", request, false).is_err());
}

#[test]
fn a_late_change_to_hidden_cost_quota_or_projection_aborts_import_and_can_retry() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.db");
    fixture(&source, include_str!("../tests/v3.sql"));
    fixture(
        &source,
        "INSERT INTO usage_events SELECT node_id,'covered',app_type,provider_id,model,
        input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,input_token_semantics,
        total_cost_usd,42,data_source,service_tier,service_tier_source,reasoning_effort,
        status_code,first_token_ms,error_message FROM usage_events;",
    );
    let input = json!({"sources":[{"path":source}],"limit":1});
    let mut ctx = Context::for_test(dir.path());
    let preview = handle(&mut ctx, &request(input.clone(), Phase::Preview, None)).unwrap();
    assert_eq!(preview["verified"], 4);
    assert_eq!(preview["excluded"], 1);
    let commit = request(input, Phase::Apply, Some(preview));
    let db = Connection::open(dir.path().join("ledger.db")).unwrap();
    ledger::init(&db).unwrap();
    let before = ledger::stamp(&db).unwrap();
    for mutation in [
        "UPDATE entries SET body=json_set(body,'$.metric.quota.metrics[0].percent',88.0) WHERE kind='quota'",
        "UPDATE entries SET body=json_set(body,'$.metric.usage.cost_usd','0.5') WHERE id='covered'",
        "UPDATE entries SET provider='wrong' WHERE id='overlap'",
        "UPDATE entries SET origin='changed' WHERE id='covered'",
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER damage AFTER INSERT ON entries WHEN NEW.kind='quota'
            BEGIN {mutation}; END;"
        ))
        .unwrap();
        let error = handle(&mut ctx, &commit).unwrap_err();
        assert!(error.to_string().contains("readback"), "{error}");
        assert!(!format!("{error:#}").contains("covered"));
        assert_eq!(snapshot::export(&db, json!({})).unwrap()["total"], 0);
        assert_eq!(ledger::stamp(&db).unwrap(), before);
        db.execute_batch("DROP TRIGGER damage").unwrap();
    }
    let result = handle(&mut ctx, &commit).unwrap();
    assert_eq!(result["inserted"], 4);
    assert_eq!(result["verified"], 4);
}
