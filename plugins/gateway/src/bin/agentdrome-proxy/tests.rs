//! Exercise the real controller and an in-memory SQLite store. These stubs
//! never obtain credentials, resolve network endpoints or contact a model.
use super::*;
use std::collections::HashMap;

const ONE: &str = "10000000-0000-4000-a000-000000000001";
const TWO: &str = "10000000-0000-4000-a000-000000000002";
const THREE: &str = "10000000-0000-4000-a000-000000000003";

struct Mock {
    deps: Value,
    profiles: HashMap<String, Value>,
    accounts: HashMap<String, Value>,
    calls: Vec<Value>,
    advice: Option<Value>,
    quota: Value,
    quota_reads: Vec<Value>,
    directory: Value,
}

impl Mock {
    fn new() -> Self {
        let mut accounts = HashMap::new();
        let mut profiles = HashMap::new();
        for id in [ONE, TWO, THREE] {
            let account = Uuid::new_v4().to_string();
            accounts.insert(
                account.clone(),
                json!({"id":account,"app":"codex","custody":"local",
                "kind":"api_key","revision":7,"status":"ready"}),
            );
            profiles.insert(
                id.to_string(),
                json!({"id":id,"name":"Synthetic","app":"codex",
                "protocol":"responses","base_url":"http://127.0.0.1:1/v1","account_id":account,
                "model":"example/demo-v3","assigned":false,"custody":"local","revision":4}),
            );
        }
        Self {
            profiles,
            accounts,
            calls: vec![],
            advice: None,
            deps: json!({"gateway.local.responses":{"id":"gateway","version":"1",
                "permissions":["model-content","network"],"grants":["provider.resolve","proxy.resolve"]},
                "routing.select":{"id":"routing-ordered","version":"1","digest":"a".repeat(64),"bound":true},
                "telemetry.quota_status":{},"quota.targets":{}}),
            quota: json!({"items":[]}),
            quota_reads: vec![],
            directory: json!({"targets":[]}),
        }
    }

    fn set_balance(&mut self) {
        let target = json!({"id":format!("provider:{ONE}"),"provider_ref":ONE,
            "account_ref":self.profiles[ONE]["account_id"],"revision":"bound:v1","pool_ref":"balance:one"});
        let mut entry = json!({"node":"local","app":"codex","available":true,"custody":"local",
            "status":"ready","kind":"balance","capability":"quota.balance"});
        entry
            .as_object_mut()
            .unwrap()
            .extend(target.as_object().unwrap().clone());
        self.directory = json!({"targets":[entry]});
        self.quota = json!({"items":[{"node":"local","app":"codex","provider":ONE,"target_v2":target,
            "at":100,"last_success_at":100,"status":"ok","metrics":[{
                "key":"balance.USD","label":"demo","remaining":75.0,"total":100.0,"unit":"USD"}]}]});
    }
}

impl Host for Mock {
    fn resolutions(&self) -> Option<&Value> {
        Some(&self.deps)
    }
    fn call(&mut self, capability: &str, input: Value) -> Result<Value> {
        match capability {
            "provider.get" => Ok(self
                .profiles
                .get(input["id"].as_str().unwrap())
                .context("provider")?
                .clone()),
            "account.get" => Ok(self
                .accounts
                .get(input["id"].as_str().unwrap())
                .context("account")?
                .clone()),
            "routing.select" => {
                self.calls.push(input.clone());
                if let Some(advice) = &self.advice {
                    return Ok(advice.clone());
                }
                let previous = input["attempts"].as_array().unwrap();
                let mut eligible = vec![];
                let mut excluded = vec![];
                let policy = self.deps["routing.select"]["id"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("routing-")
                    .unwrap();
                for c in input["candidates"].as_array().unwrap() {
                    if previous.iter().any(|a| a["id"] == c["id"])
                        || policy == "fixed" && c["id"] != ONE
                        || policy != "fixed" && c["health"] == "unhealthy"
                        || policy == "weighted" && c["quota_percent"] == 0.0
                    {
                        excluded.push(json!({"id":c["id"],"revision":4,"reason":"not_fixed"}));
                    } else {
                        let reason = if policy == "fixed" {
                            "fixed"
                        } else if policy == "weighted" {
                            "session_weight"
                        } else {
                            "healthy_order"
                        };
                        eligible.push(json!({"id":c["id"],"revision":4,"reason":reason}));
                    }
                }
                Ok(
                    json!({"version":1,"policy":policy,"reason":eligible.first().map(|c|c["reason"].as_str().unwrap()).unwrap_or("no_eligible_route"),
                    "decision":if eligible.is_empty(){"stop"}else if previous.is_empty(){"send"}else{"retry"},
                    "candidates":eligible,"excluded":excluded}),
                )
            }
            "telemetry.quota_status" => {
                let mut page = self.quota.clone();
                page["items"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|q| q["target_v2"]["id"] == input["target_id"]);
                self.quota_reads.push(input);
                Ok(page)
            }
            "quota.targets" => Ok(self.directory.clone()),
            _ => panic!("unexpected callback {capability}"),
        }
    }
}

fn request(cap: &str, input: Value) -> Call {
    Call {
        node: "local".into(),
        local_node: "local".into(),
        app: "codex".into(),
        instance: "default".into(),
        capability: cap.into(),
        input,
        phase: match cap {
            "proxy.configure" => Phase::Preview,
            "proxy.dispatch" | "proxy.finish" => Phase::Apply,
            _ => Phase::Query,
        },
        role: Default::default(),
        preview: None,
        hub_id: None,
    }
}

fn config() -> Value {
    json!({"enabled":true,"provider_id":ONE,"weight":3,"alternatives":[
        {"provider_id":TWO,"weight":2},{"provider_id":THREE}],"allow_retry":true})
}

fn setup() -> (Mock, Connection) {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE routes(app TEXT PRIMARY KEY,body TEXT NOT NULL)")
        .unwrap();
    (Mock::new(), db)
}

fn apply(ctx: &mut Mock, db: &Connection, input: Value) -> Value {
    let mut call = request("proxy.configure", input);
    let preview = invoke(ctx, &call, db, 1).unwrap();
    assert_eq!(preview, invoke(ctx, &call, db, 2).unwrap());
    assert!(preview["after"].get("generation").is_none());
    assert!(
        preview["after"]["routing"]["alternatives"][0]["route"]
            .get("generation")
            .is_none()
    );
    call.preview = Some(preview);
    call.phase = Phase::Apply;
    invoke(ctx, &call, db, 3).unwrap()["after"].clone()
}

fn dispatch(route: &Value) -> Call {
    request(
        "proxy.dispatch",
        json!({"generation":route["generation"],"boot":Uuid::new_v4(),
        "attempt":Uuid::new_v4(),"request_id":Uuid::new_v4(),"session_hash":"a".repeat(64)}),
    )
}

fn next(call: &Call) -> Call {
    let mut result = call.clone();
    result.input["attempt"] = json!(Uuid::new_v4());
    result
}

fn finish(call: &Call, outcome: &str) -> Call {
    request(
        "proxy.finish",
        json!({"boot":call.input["boot"],"attempt":call.input["attempt"],"outcome":outcome}),
    )
}

#[test]
fn stable_preview_pins_selector_provider_and_account_for_every_member() {
    let (mut ctx, db) = setup();
    let mut call = request("proxy.configure", config());
    call.preview = Some(invoke(&mut ctx, &call, &db, 1).unwrap());
    call.phase = Phase::Apply;
    ctx.deps["routing.select"]["digest"] = json!("b".repeat(64));
    assert!(invoke(&mut ctx, &call, &db, 2).is_err());
    ctx.deps["routing.select"]["digest"] = json!("a".repeat(64));
    ctx.profiles.get_mut(TWO).unwrap()["revision"] = json!(5);
    assert!(invoke(&mut ctx, &call, &db, 2).is_err());
    ctx.profiles.get_mut(TWO).unwrap()["revision"] = json!(4);
    let route = apply(&mut ctx, &db, config());
    let bare = route["routing"]["alternatives"][0]["route"].clone();
    assert_eq!(bare["generation"], route["generation"]);
    let resolve = request(
        "proxy.resolve",
        json!({"generation":route["generation"],"provider_id":TWO}),
    );
    assert_eq!(invoke(&mut ctx, &resolve, &db, 4).unwrap(), bare);
    assert_eq!(
        invoke(&mut ctx, &request("proxy.resolve", json!({})), &db, 4).unwrap(),
        route
    );
    assert!(
        invoke(
            &mut ctx,
            &request("proxy.resolve", json!({"provider_id":TWO})),
            &db,
            4
        )
        .is_err()
    );
    let status = request("proxy.status", json!({}));
    assert_eq!(invoke(&mut ctx, &status, &db, 4).unwrap()["ready"], true);
    let account = bare["account_id"].as_str().unwrap().to_string();
    ctx.accounts.get_mut(&account).unwrap()["revision"] = json!(8);
    assert_eq!(invoke(&mut ctx, &status, &db, 4).unwrap()["ready"], false);
    assert!(invoke(&mut ctx, &resolve, &db, 4).is_err());
    assert_eq!(
        invoke(&mut ctx, &dispatch(&route), &db, 4).unwrap()["reason"],
        "route_changed"
    );
    let updated = apply(&mut ctx, &db, config());
    assert_ne!(updated["generation"], route["generation"]);
    assert!(invoke(&mut ctx, &resolve, &db, 4).is_err());
    ctx.deps["routing.select"]["id"] = json!("routing-weighted");
    assert_eq!(invoke(&mut ctx, &status, &db, 4).unwrap()["ready"], false);
    assert!(ctx.calls.is_empty());
}

#[test]
fn invalid_profiles_and_ambiguous_configuration_cannot_be_previewed() {
    let (mut ctx, db) = setup();
    for (key, value) in [
        ("weight", json!(0)),
        ("weight", json!(1001)),
        ("alternatives", json!([{"provider_id":ONE}])),
        ("alternatives", json!([{"provider_id":TWO,"weight":0}])),
        ("alternatives", json!(vec![json!({"provider_id":THREE}); 8])),
        ("alternatives", json!([])),
        ("enabled", json!(false)),
    ] {
        let mut input = config();
        input[key] = value;
        assert!(invoke(&mut ctx, &request("proxy.configure", input), &db, 1).is_err());
    }
    let call = request("proxy.configure", config());
    for (field, value) in [
        ("app", json!("agy")),
        ("protocol", json!("chat")),
        ("model", json!("demo-v3")),
        ("custody", json!("hub")),
        ("assigned", json!(true)),
    ] {
        let prev = ctx.profiles[TWO][field].clone();
        ctx.profiles.get_mut(TWO).unwrap()[field] = value;
        assert!(invoke(&mut ctx, &call, &db, 1).is_err());
        ctx.profiles.get_mut(TWO).unwrap()[field] = prev;
    }
    ctx.deps["routing.select"]["bound"] = json!(false);
    assert!(invoke(&mut ctx, &call, &db, 1).is_err());
    assert!(load(&db, "codex").unwrap().is_none());
}

#[test]
fn single_provider_remains_fixed_without_routing_plugins_or_schema_migration() {
    let (mut ctx, db) = setup();
    ctx.deps.as_object_mut().unwrap().remove("routing.select");
    let route = apply(
        &mut ctx,
        &db,
        json!({"enabled":true,"provider_id":ONE,"weight":7}),
    );
    assert!(route.get("routing").is_none());
    let history = request("proxy.history", json!({}));
    assert_eq!(
        invoke(&mut ctx, &history, &db, 1).unwrap()["items"],
        json!([])
    );
    let call = dispatch(&route);
    let mut query = call.clone();
    query.phase = Phase::Query;
    assert!(invoke(&mut ctx, &query, &db, 1).is_err());
    let reply = invoke(&mut ctx, &call, &db, 1).unwrap();
    assert_eq!(reply["route"], route);
    assert_eq!(reply["allow_retry"], false);
    invoke(&mut ctx, &finish(&call, "unsubmitted"), &db, 2).unwrap();
    assert_eq!(
        invoke(&mut ctx, &next(&call), &db, 3).unwrap()["decision"],
        "stop"
    );
    assert!(ctx.calls.is_empty());
}

#[test]
fn fixed_with_alternatives_never_switches_or_retries() {
    let (mut ctx, db) = setup();
    ctx.deps["routing.select"]["id"] = json!("routing-fixed");
    ctx.deps["routing.select"]
        .as_object_mut()
        .unwrap()
        .remove("digest");
    let route = apply(&mut ctx, &db, config());
    let call = dispatch(&route);
    let reply = invoke(&mut ctx, &call, &db, 1).unwrap();
    assert_eq!(reply["route"]["provider_id"], ONE);
    assert!(reply["route"].get("routing").is_none());
    assert_eq!(reply["allow_retry"], false);
    invoke(&mut ctx, &finish(&call, "rejected"), &db, 2).unwrap();
    assert_eq!(
        invoke(&mut ctx, &next(&call), &db, 3).unwrap()["decision"],
        "stop"
    );
    assert_eq!(ctx.calls.len(), 1);
}

#[test]
fn only_safe_finished_attempts_get_a_new_selection_with_the_same_grants() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, config());
    let mut first = dispatch(&route);
    first.input["authorized"] = json!([{"id":TWO,"revision":4}]);
    assert_eq!(
        invoke(&mut ctx, &first, &db, 7).unwrap()["reason"],
        "unauthorized"
    );
    assert!(ctx.calls.is_empty());
    first.input["authorized"] = json!([
        {"id":ONE,"revision":4},{"id":TWO,"revision":3},{"id":THREE,"revision":4},
        {"id":Uuid::new_v4(),"revision":2}]);
    let decision = invoke(&mut ctx, &first, &db, 7).unwrap();
    assert_eq!(decision["decision"], "send");
    assert_eq!(decision["route"]["provider_id"], ONE);
    assert_eq!(decision["allow_retry"], true);
    let snapshot = &ctx.calls[0];
    assert_eq!(
        snapshot["authorized"],
        json!([{"id":ONE,"revision":4},{"id":THREE,"revision":4}])
    );
    assert_eq!(snapshot["candidates"][1]["weight"], 1);
    for private in [
        TWO,
        "account",
        "base_url",
        "127.0.0.1",
        "Synthetic",
        "generation",
        "boot",
    ] {
        assert!(!snapshot.to_string().contains(private))
    }
    assert_eq!(
        invoke(&mut ctx, &first, &db, 7).unwrap()["decision"],
        "stop"
    );
    let second = next(&first);
    assert_eq!(
        invoke(&mut ctx, &second, &db, 7).unwrap()["reason"],
        "retry_unsafe"
    );
    let rejected = finish(&first, "rejected");
    let ack = invoke(&mut ctx, &rejected, &db, 8).unwrap();
    assert_eq!(ack, invoke(&mut ctx, &rejected, &db, 9).unwrap());
    assert!(invoke(&mut ctx, &finish(&first, "success"), &db, 8).is_err());
    for (key, value) in [
        ("boot", json!(Uuid::new_v4())),
        ("session_hash", json!("f".repeat(64))),
        (
            "authorized",
            json!([{"id":ONE,"revision":4},{"id":TWO,"revision":4},{"id":THREE,"revision":4}]),
        ),
    ] {
        let mut altered = second.clone();
        altered.input[key] = value;
        assert_eq!(
            invoke(&mut ctx, &altered, &db, 9).unwrap()["decision"],
            "stop"
        );
    }
    assert_eq!(ctx.calls.len(), 1);
    let decision = invoke(&mut ctx, &second, &db, 9).unwrap();
    assert_eq!(decision["decision"], "retry");
    assert_eq!(decision["route"]["provider_id"], THREE);
    assert_eq!(decision["allow_retry"], false);
    assert_eq!(
        ctx.calls[1]["attempts"],
        json!([{"id":ONE,"revision":4,"state":"rejected",
        "stream_started":false,"possibly_billed":false}])
    );
    invoke(&mut ctx, &finish(&second, "unsubmitted"), &db, 10).unwrap();
    assert_eq!(
        invoke(&mut ctx, &next(&second), &db, 11).unwrap()["reason"],
        "no_eligible_route"
    );
    assert_eq!(ctx.calls.len(), 2);
    let history = request("proxy.history", json!({"limit":1}));
    let page = invoke(&mut ctx, &history, &db, 11).unwrap();
    assert_eq!(page["next_offset"], 1);
    assert_eq!(page["items"][0]["attempt_number"], 2);
    assert_eq!(page["items"][0]["finished_at"], 10);
    assert!(!page.to_string().contains("session"));
    assert!(!page.to_string().contains("account"));
    let mut other = history;
    other.app = "agy".into();
    assert_eq!(
        invoke(&mut ctx, &other, &db, 11).unwrap()["items"],
        json!([])
    );
}

#[test]
fn unsafe_completion_denial_and_restarts_never_retry() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, config());
    for (i, outcome) in ["cancelled", "denied", "success", "unknown", "failed"]
        .iter()
        .enumerate()
    {
        let call = dispatch(&route);
        assert_eq!(
            invoke(&mut ctx, &call, &db, 10).unwrap()["decision"],
            "send"
        );
        let mut bad = finish(&call, outcome);
        bad.app = "agy".into();
        assert!(invoke(&mut ctx, &bad, &db, 11).is_err());
        bad.app = "codex".into();
        bad.input["boot"] = json!(Uuid::new_v4());
        assert!(invoke(&mut ctx, &bad, &db, 11).is_err());
        invoke(&mut ctx, &finish(&call, outcome), &db, 11).unwrap();
        assert_eq!(
            invoke(&mut ctx, &next(&call), &db, 12).unwrap()["reason"],
            "retry_unsafe"
        );
        let status = invoke(&mut ctx, &request("proxy.status", json!({})), &db, 12).unwrap();
        assert_eq!(status["candidates"][0]["failures"], i.saturating_sub(2));
    }
    let pending = dispatch(&route);
    invoke(&mut ctx, &pending, &db, 13).unwrap();
    let mut restarted = next(&pending);
    restarted.input["boot"] = json!(Uuid::new_v4());
    assert_eq!(
        invoke(&mut ctx, &restarted, &db, 16).unwrap()["decision"],
        "stop"
    );
    apply(&mut ctx, &db, json!({"enabled":false}));
    invoke(&mut ctx, &finish(&pending, "unsubmitted"), &db, 17).unwrap();
    let fresh = apply(&mut ctx, &db, config());
    let mut other = next(&pending);
    other.input["generation"] = fresh["generation"].clone();
    assert_eq!(
        invoke(&mut ctx, &other, &db, 17).unwrap()["decision"],
        "stop"
    );
}

#[test]
fn cooldown_allows_one_probe_and_health_is_scoped_to_exact_revisions() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, config());
    let call = dispatch(&route);
    let fresh = || {
        let mut c = next(&call);
        c.input["request_id"] = json!(Uuid::new_v4());
        c
    };
    for at in 100..103 {
        let first = fresh();
        assert_eq!(
            invoke(&mut ctx, &first, &db, at).unwrap()["route"]["provider_id"],
            ONE
        );
        let ack = finish(&first, "unsubmitted");
        invoke(&mut ctx, &ack, &db, at).unwrap();
        invoke(&mut ctx, &ack, &db, at).unwrap();
    }
    let status = request("proxy.status", json!({}));
    let blocked = invoke(&mut ctx, &status, &db, 161).unwrap();
    assert_eq!(blocked["candidates"][0]["failures"], 3);
    assert_eq!(blocked["candidates"][0]["blocked_until"], 162);
    assert_eq!(
        invoke(&mut ctx, &fresh(), &db, 161).unwrap()["route"]["provider_id"],
        TWO
    );
    let probe = fresh();
    assert_eq!(
        invoke(&mut ctx, &probe, &db, 162).unwrap()["route"]["provider_id"],
        ONE
    );
    assert_eq!(
        invoke(&mut ctx, &fresh(), &db, 163).unwrap()["route"]["provider_id"],
        TWO
    );
    invoke(&mut ctx, &finish(&probe, "success"), &db, 164).unwrap();
    let recovered = invoke(&mut ctx, &status, &db, 164).unwrap();
    assert_eq!(recovered["candidates"][0]["failures"], 0);
    assert_eq!(recovered["candidates"][0]["health"], "healthy");
    let late = fresh();
    invoke(&mut ctx, &late, &db, 165).unwrap();
    ctx.profiles.get_mut(ONE).unwrap()["revision"] = json!(5);
    apply(&mut ctx, &db, config());
    invoke(&mut ctx, &finish(&late, "failed"), &db, 166).unwrap();
    let fresh = invoke(&mut ctx, &status, &db, 166).unwrap();
    assert_eq!(fresh["candidates"][0]["health"], "unknown");
    assert_eq!(fresh["candidates"][0]["failures"], 0);
}

#[test]
fn quota_matches_exact_target_freshness_and_unit_without_refresh() {
    let (mut ctx, db) = setup();
    ctx.set_balance();
    ctx.deps["routing.select"]["id"] = json!("routing-weighted");
    let route = apply(&mut ctx, &db, config());
    let status = request("proxy.status", json!({}));
    let sample = invoke(&mut ctx, &status, &db, 400).unwrap();
    assert_eq!(sample["candidates"][0]["quota_percent"], 75.0);
    assert_eq!(sample["candidates"][0]["quota_at"], 100);
    assert!(sample["candidates"][1]["quota_percent"].is_null());
    for now in [99, 401] {
        assert!(
            invoke(&mut ctx, &status, &db, now).unwrap()["candidates"][0]["quota_percent"]
                .is_null()
        );
    }
    for field in [
        "revision",
        "account_ref",
        "pool_ref",
        "provider_ref",
        "node",
        "app",
        "status",
    ] {
        let old = ctx.directory["targets"][0][field].clone();
        ctx.directory["targets"][0][field] = json!("changed");
        assert!(
            invoke(&mut ctx, &status, &db, 110).unwrap()["candidates"][0]["quota_percent"]
                .is_null()
        );
        ctx.directory["targets"][0][field] = old;
    }
    ctx.quota["items"][0]["status"] = json!("timeout");
    assert!(
        invoke(&mut ctx, &status, &db, 110).unwrap()["candidates"][0]["quota_percent"].is_null()
    );
    ctx.quota["items"][0]["status"] = json!("ok");
    ctx.quota["items"][0]["metrics"][0]["remaining"] = json!(0);
    ctx.quota["items"][0]["metrics"][0]["total"] = Value::Null;
    let decision = invoke(&mut ctx, &dispatch(&route), &db, 110).unwrap();
    assert_eq!(ctx.calls[0]["candidates"][0]["quota_percent"], 0.0);
    assert_eq!(decision["route"]["provider_id"], TWO);
    let mut other = ctx.quota["items"][0]["metrics"][0].clone();
    other["key"] = json!("balance.CNY");
    other["remaining"] = json!(10);
    ctx.quota["items"][0]["metrics"]
        .as_array_mut()
        .unwrap()
        .push(other);
    assert!(
        invoke(&mut ctx, &status, &db, 110).unwrap()["candidates"][0]["quota_percent"].is_null()
    );
}

#[test]
fn untrusted_selector_cannot_add_change_repeat_or_identify_a_route() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, config());
    let choice = |id: &str| json!({"id":id,"revision":4,"reason":"never copy advice text"});
    let valid = json!({"version":1,"policy":"ordered","decision":"send","reason":"never copy advice text",
        "candidates":[choice(ONE),choice(TWO),choice(THREE)],"excluded":[]});
    let call = dispatch(&route);
    for (key, value) in [
        ("version", json!(2)),
        ("decision", json!("retry")),
        ("policy", json!("weighted")),
        ("extra", json!("freeform")),
        ("candidates", json!([choice(ONE), choice(ONE), choice(TWO)])),
        ("candidates", json!([choice(ONE), choice(TWO)])),
        (
            "candidates",
            json!([
                choice(ONE),
                choice(TWO),
                choice(&Uuid::new_v4().to_string())
            ]),
        ),
    ] {
        let mut advice = valid.clone();
        advice[key] = value;
        ctx.advice = Some(advice);
        assert_eq!(
            invoke(&mut ctx, &call, &db, 5).unwrap()["reason"],
            "invalid_selection"
        );
    }
    let mut changed = valid.clone();
    changed["candidates"][0]["revision"] = json!(5);
    ctx.advice = Some(changed);
    assert_eq!(invoke(&mut ctx, &call, &db, 5).unwrap()["decision"], "stop");
    ctx.advice = Some(valid.clone());
    let first = invoke(&mut ctx, &call, &db, 5).unwrap();
    assert_eq!(first["reason"], "policy_selected");
    invoke(&mut ctx, &finish(&call, "unsubmitted"), &db, 5).unwrap();
    let mut repeated = valid;
    repeated["decision"] = json!("retry");
    ctx.advice = Some(repeated);
    assert_eq!(
        invoke(&mut ctx, &next(&call), &db, 5).unwrap()["decision"],
        "stop"
    );
    let page = invoke(&mut ctx, &request("proxy.history", json!({})), &db, 6).unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(!page.to_string().contains("advice"));
}

#[test]
fn a_new_host_retires_old_boot_across_apps_and_closes_only_abandoned_attempts() {
    let (mut ctx, db) = setup();
    let route = apply(&mut ctx, &db, json!({"enabled":true,"provider_id":ONE}));
    let codex = dispatch(&route);
    assert_eq!(
        invoke(&mut ctx, &codex, &db, 2).unwrap()["decision"],
        "send"
    );

    // Both applications share the host's boot, but never share route data.
    ctx.deps["gateway.local.gemini"] = ctx.deps["gateway.local.responses"].clone();
    let profile = ctx.profiles.get_mut(THREE).unwrap();
    profile["app"] = json!("agy");
    profile["protocol"] = json!("gemini");
    profile["model"] = json!("sample-1");
    ctx.accounts
        .get_mut(profile["account_id"].as_str().unwrap())
        .unwrap()["app"] = json!("agy");
    let mut config = request(
        "proxy.configure",
        json!({"enabled":true,"provider_id":THREE}),
    );
    config.app = "agy".into();
    config.preview = Some(invoke(&mut ctx, &config, &db, 2).unwrap());
    config.phase = Phase::Apply;
    let mut agy = dispatch(&invoke(&mut ctx, &config, &db, 2).unwrap()["after"]);
    agy.app = "agy".into();
    agy.input["boot"] = codex.input["boot"].clone();
    assert_eq!(invoke(&mut ctx, &agy, &db, 3).unwrap()["decision"], "send");

    let mut history = request("proxy.history", json!({}));
    assert_eq!(
        invoke(&mut ctx, &history, &db, 4).unwrap()["items"][0]["outcome"],
        "pending"
    );
    let new_host = dispatch(&route);
    assert_eq!(
        invoke(&mut ctx, &new_host, &db, 5).unwrap()["decision"],
        "send"
    );
    let page = invoke(&mut ctx, &history, &db, 6).unwrap();
    assert_eq!(page["items"][0]["outcome"], "pending");
    assert_eq!(page["items"][1]["outcome"], "unknown");
    assert_eq!(page["items"][1]["finished_at"], 5);
    history.app = "agy".into();
    assert_eq!(
        invoke(&mut ctx, &history, &db, 6).unwrap()["items"][0]["outcome"],
        "unknown"
    );

    // An old boot cannot take back authority by creating a fresh request.
    let mut delayed = dispatch(&route);
    delayed.input["boot"] = codex.input["boot"].clone();
    assert_eq!(
        invoke(&mut ctx, &delayed, &db, 6).unwrap()["decision"],
        "stop"
    );
    assert!(invoke(&mut ctx, &finish(&codex, "success"), &db, 6).is_err());
    assert_eq!(
        invoke(&mut ctx, &next(&codex), &db, 6).unwrap()["decision"],
        "stop"
    );
    let status = invoke(&mut ctx, &request("proxy.status", json!({})), &db, 6).unwrap();
    assert_eq!(status["candidates"][0]["failures"], 0);
    assert_eq!(
        invoke(&mut ctx, &finish(&new_host, "success"), &db, 7).unwrap()["finished"],
        true
    );
}

#[test]
fn bounded_history_retains_inflight_attempts_and_exact_private_replay_receipts() {
    let (mut ctx, db) = setup();
    let mut input = config();
    input["filters"] = filtering::install(&mut ctx);
    let route = apply(&mut ctx, &db, input);
    let pending = dispatch(&route);
    invoke(&mut ctx, &pending, &db, 10).unwrap();
    let fresh = || {
        let mut c = next(&pending);
        c.input["request_id"] = json!(Uuid::new_v4());
        c
    };
    let first = fresh();
    invoke(&mut ctx, &first, &db, 10).unwrap();
    let receipt = finish(&first, "rejected");
    let ack = invoke(&mut ctx, &receipt, &db, 10).unwrap();
    for now in 11..267 {
        let call = fresh();
        let tx = db.unchecked_transaction().unwrap();
        invoke(&mut ctx, &call, &tx, now).unwrap();
        invoke(&mut ctx, &finish(&call, "success"), &tx, now).unwrap();
        tx.commit().unwrap();
    }
    let history = request("proxy.history", json!({"offset":256}));
    let page = invoke(&mut ctx, &history, &db, 267).unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["outcome"], "pending");
    assert_eq!(page["items"][0]["attempt"], pending.input["attempt"]);
    assert_eq!(invoke(&mut ctx, &receipt, &db, 268).unwrap(), ack);
    assert!(invoke(&mut ctx, &finish(&first, "success"), &db, 268).is_err());
    assert_eq!(
        invoke(&mut ctx, &next(&first), &db, 268).unwrap()["decision"],
        "stop"
    );
    let mut reused = fresh();
    reused.input["attempt"] = first.input["attempt"].clone();
    assert_eq!(
        invoke(&mut ctx, &reused, &db, 268).unwrap()["decision"],
        "stop"
    );
    let mut delayed = finish(&pending, "denied");
    delayed.input["filter_failure"] = json!("event");
    let ack = invoke(&mut ctx, &delayed, &db, 269).unwrap();
    assert_eq!(invoke(&mut ctx, &delayed, &db, 270).unwrap(), ack);
    delayed.input["filter_failure"] = json!("request");
    assert!(invoke(&mut ctx, &delayed, &db, 270).is_err());
    assert!(invoke(&mut ctx, &finish(&pending, "denied"), &db, 270).is_err());
    assert_eq!(
        invoke(&mut ctx, &history, &db, 270).unwrap()["items"],
        json!([])
    );
    let status = invoke(&mut ctx, &request("proxy.status", json!({})), &db, 271).unwrap();
    assert_eq!(status["candidates"][0]["failures"], 0);
}

mod balance;
mod filtering;
mod pins;
