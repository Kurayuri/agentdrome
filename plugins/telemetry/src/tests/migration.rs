use super::*;

fn fixture(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn approve(ctx: &mut Context, input: &Value) -> Result<Value> {
    let preview = handle(ctx, &request("import", input.clone(), Phase::Preview))?;
    let mut run = request("import", input.clone(), Phase::Apply);
    run.preview = Some(preview);
    handle(ctx, &run)
}

#[test]
fn v3_and_local_ingestion_preserves_authority_daily_coverage_and_quota() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path().join("state"));
    let center = dir.path().join("central.db");
    let client = dir.path().join("usage.db");
    let switch = dir.path().join("cc-switch.db");
    let quota_db = dir.path().join("quota-history.db");
    fixture(&center, include_str!("v3.sql"));
    fixture(&client,"CREATE TABLE proxy_request_logs(app_type TEXT,provider_id TEXT,request_id TEXT,model TEXT,
        input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_creation_tokens INTEGER,
        input_token_semantics INTEGER,total_cost_usd TEXT,created_at INTEGER,last_collector TEXT,data_source TEXT);
        INSERT INTO proxy_request_logs VALUES('codex','p','old','m',555,20,10,0,2,'100',2,'cc-switch','codex_session'),
          ('codex','p','pending','m',90,10,10,0,0,'0.0067',86408,'cc-switch','codex_session'),
          ('codex','p','overlap','m',20,5,0,0,2,'0.1',86402,'cc-switch','codex_session');");
    fixture(&switch,"CREATE TABLE proxy_request_logs(app_type TEXT,provider_id TEXT,request_id TEXT,model TEXT,
        input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_creation_tokens INTEGER,
        total_cost_usd TEXT,created_at INTEGER,data_source TEXT);
        INSERT INTO proxy_request_logs VALUES('codex','p','pending','m',90,10,10,0,'0.0067',86408,'codex_session');
        CREATE TABLE providers(id TEXT,settings_config TEXT);
        INSERT INTO providers VALUES ('p','NOT_FOR_EXPORT');");
    fixture(&quota_db,"CREATE TABLE quota_observations(observation_id TEXT,app_type TEXT,provider_id TEXT,sampled_at INTEGER);
        CREATE TABLE quota_metrics(observation_id TEXT,metric_key TEXT,metric_label TEXT,utilization_percent REAL,
            used REAL,remaining REAL,total REAL,unit TEXT,resets_at INTEGER);
        INSERT INTO quota_observations VALUES ('o1','agy','q',12),('o2','agy','q',15);
        INSERT INTO quota_metrics VALUES('o1','week','Weekly',35.0,NULL,NULL,NULL,NULL,600),('o2','week','Weekly',41.0,NULL,NULL,NULL,NULL,600);");
    let input = json!({"sources":[{"path":switch},{"path":client},{"path":center,"node_map":{"uuid-a":"real"}},{"path":quota_db}]});
    let before = std::fs::read(&center).unwrap();
    let pre = handle(&mut ctx, &request("import", input.clone(), Phase::Preview)).unwrap();
    assert_eq!(pre["dry_run"], true);
    assert!(!dir.path().join("state").exists());
    assert_eq!(pre["after"]["requests"], 6);
    assert_eq!(pre["after"]["input"], 1180);
    assert_eq!(pre["after"]["cost_usd"], "0.1067");
    assert_eq!(pre["observations"], 2);
    assert_eq!(pre["excluded"], 1);
    assert_eq!(pre["conflicts"], 1);
    assert_eq!(pre["duplicates"], 2);
    let done = approve(&mut ctx, &input).unwrap();
    assert_eq!(done["after"], pre["after"]);
    assert_eq!(std::fs::read(&center).unwrap(), before);
    let repeat = approve(&mut ctx, &input).unwrap();
    assert_eq!(repeat["inserted"], 0);
    assert_eq!(repeat["after"], pre["after"]);
    let exported = read(&mut ctx, "export", json!({})).to_string();
    assert!(!exported.contains("NOT_FOR_EXPORT"));
    let history = read(&mut ctx, "history", json!({"from":86400}));
    assert_eq!(history["records"][1]["tier_source"], "response");
    assert_eq!(history["records"][1]["first_token_ms"], 0);
    assert_eq!(
        read(&mut ctx, "summary", json!({"from":1,"to":86400}))["requests"],
        0
    );
    assert_eq!(
        read(&mut ctx, "quota", json!({"node":"real"}))["observations"][0]["id"],
        "o2"
    );
}

#[test]
fn changed_input_or_wal_sidecar_refuses_commit() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path().join("state"));
    let path = dir.path().join("snapshot.db");
    fixture(&path, include_str!("v3.sql"));
    let input = json!({"sources":[{"path":path}]});
    let mut run = request("import", input.clone(), Phase::Apply);
    run.preview =
        Some(handle(&mut ctx, &request("import", input.clone(), Phase::Preview)).unwrap());
    fixture(&path, "UPDATE usage_events SET output_tokens=23");
    assert!(handle(&mut ctx, &run).is_err());
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 0);
    std::fs::write(dir.path().join("snapshot.db-wal"), "synthetic").unwrap();
    assert!(approve(&mut ctx, &input).is_err());
}

#[test]
fn compacted_client_day_and_native_proxy_match_are_never_double_counted() {
    let dir = tempdir().unwrap();
    let mut ctx = Context::for_test(dir.path().join("state"));
    let path = dir.path().join("switch.db");
    fixture(&path,"CREATE TABLE usage_daily_rollups(date TEXT,app_type TEXT,provider_id TEXT,model TEXT,
        request_count INTEGER,success_count INTEGER,input_tokens INTEGER,output_tokens INTEGER,
        avg_latency_ms REAL,total_cost_usd TEXT);
        INSERT INTO usage_daily_rollups VALUES ('1970-01-02','codex','p','model',10,9,100,50,15.25,'0.14');
        CREATE TABLE proxy_request_logs(request_id TEXT,provider_id TEXT,app_type TEXT,model TEXT,
        input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,status_code INTEGER,
        total_cost_usd TEXT,created_at INTEGER,data_source TEXT);
        INSERT INTO proxy_request_logs VALUES ('pr','p','codex','model',100,5,20,200,'0.02',100,'proxy');");
    approve(
        &mut ctx,
        &json!({"sources":[{"path":path,"utc_offset_minutes":0}]}),
    )
    .unwrap();
    write(
        &mut ctx,
        "ingest",
        json!({"records":[sample("from-day",90000),sample("from-proxy",101)]}),
    )
    .unwrap();
    let sum = read(&mut ctx, "summary", json!({}));
    assert_eq!(sum["requests"], 11);
    assert_eq!(sum["cost_usd"], "0.16");
    assert_eq!(
        read(&mut ctx, "history", json!({}))["records"][0]["avg_latency_ms"],
        "15.25"
    );
}

#[test]
fn gateway_channel_is_separate_even_during_a_historical_rollup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("history.db");
    let mut ctx = Context::for_test(dir.path().join("state"));
    fixture(&path, include_str!("v3.sql"));
    let history = json!({"sources":[{"path":path,"node_map":{"uuid-a":"real"}}]});
    let baseline = approve(&mut ctx, &history).unwrap();
    let mut record = sample("gateway:1", 401);
    record["source"] = json!("gateway");
    record["tier"] = json!("priority");
    record["tier_source"] = json!("response");
    let mut ingest = request("ingest", json!({"records":[record]}), Phase::Apply);
    assert!(handle(&mut ctx, &ingest).is_err());
    ingest.role = Role::Hub;
    assert_eq!(handle(&mut ctx, &ingest).unwrap()["inserted"], 1);
    assert_eq!(handle(&mut ctx, &ingest).unwrap()["duplicates"], 1);
    assert_eq!(read(&mut ctx, "summary", json!({}))["requests"], 5);
    assert_eq!(
        read(&mut ctx, "summary", json!({"channel":"sessions"}))["cost_usd"],
        "0.1"
    );
    let q = json!({"channel":"gateway"});
    assert_eq!(read(&mut ctx, "summary", q.clone())["requests"], 1);
    assert_eq!(
        read(&mut ctx, "history", q.clone())["records"][0]["tier_source"],
        "response"
    );
    assert_eq!(read(&mut ctx, "export", json!({}))["total"], 4);
    let rerun = approve(&mut ctx, &history).unwrap();
    assert_eq!(baseline["after"], rerun["after"]);
    assert_eq!(rerun["excluded"], 0);
    let mut restored = Context::for_test(dir.path().join("other"));
    let page = read(&mut ctx, "export", json!({}));
    write(&mut restored, "restore", json!({"page":page})).unwrap();
    assert_eq!(
        read(&mut restored, "history", q.clone()),
        read(&mut ctx, "history", q)
    );
}
