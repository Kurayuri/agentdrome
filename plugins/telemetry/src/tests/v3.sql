CREATE TABLE usage_events(node_id TEXT,request_id TEXT,app_type TEXT,provider_id TEXT,model TEXT,
    input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_creation_tokens INTEGER,
    input_token_semantics INTEGER,total_cost_usd TEXT,created_at INTEGER,data_source TEXT,service_tier TEXT,
    service_tier_source TEXT,reasoning_effort TEXT,status_code INTEGER,first_token_ms INTEGER,error_message TEXT);
INSERT INTO usage_events VALUES('uuid-a','overlap','codex','p','m',25,5,3,2,1,'0.1',86402,
    'codex_session','default','response','medium',200,0,'NOT_FOR_EXPORT');
CREATE TABLE usage_daily_snapshots(node_id TEXT,app_type TEXT,provider_id TEXT,model TEXT,
    date TEXT,request_count INTEGER,input_tokens INTEGER,output_tokens INTEGER,input_token_semantics INTEGER,
    total_cost_usd TEXT,day_start_utc INTEGER,day_end_utc INTEGER);
INSERT INTO usage_daily_snapshots VALUES('uuid-a','codex','p','m','1970-01-01',4,1080,15,2,'0',0,86400);
CREATE TABLE quota_observations(node_id TEXT,observation_id TEXT,app_type TEXT,provider_id TEXT,sampled_at INTEGER);
CREATE TABLE quota_metrics(node_id TEXT,observation_id TEXT,metric_key TEXT,metric_label TEXT,utilization_percent REAL,
    used REAL,remaining REAL,total REAL,unit TEXT,resets_at INTEGER);
INSERT INTO quota_observations VALUES ('uuid-a','o1','agy','q',12);
INSERT INTO quota_metrics VALUES ('uuid-a','o1','week','Weekly',35.0,NULL,NULL,NULL,NULL,600);
