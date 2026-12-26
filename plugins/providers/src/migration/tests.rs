use super::*;
use crate::{assigned_revision, assigned_url, catalog::BalanceMethod};
use uuid::Uuid;

fn local() -> Provider {
    Provider {
        id: Uuid::new_v4().to_string(),
        account_id: Uuid::new_v4().to_string(),
        name: "example".into(),
        app: "codex".into(),
        model: "model".into(),
        protocol: "responses".into(),
        base_url: "https://example.invalid/v1".into(),
        balance_method: BalanceMethod::CreditGrants,
        custody: "local".into(),
        revision: 1,
        assigned: false,
        assigned_by: None,
        upstream_revision: None,
    }
}

fn assigned() -> Provider {
    let mut p = local();
    p.assigned = true;
    p.assigned_by = Some(Uuid::new_v4().to_string());
    p.upstream_revision = Some(p.revision);
    p.custody = "hub".into();
    p.balance_method = BalanceMethod::None;
    p.base_url = assigned_url(&p.id, &p.protocol, 9345);
    p.revision = assigned_revision(&p).unwrap();
    p
}

fn apply(page: Value) -> Call {
    serde_json::from_value(json!({"capability":"provider.restore","phase":"apply",
        "node":"node","local_node":"node","instance":"default","app":"","input":{"page":page}}))
    .unwrap()
}

#[test]
fn current_historical_and_assigned_rows_need_an_enabled_route() {
    let example = agentdrome_native_spec::lookup("demo-cli").is_some();
    for (app, protocol, custody, allowed) in [
        ("codex", "responses", "hub", true),
        ("codex", "chat", "local", true),
        ("codex", "chat", "hub", false),
        ("codex", "anthropic", "hub", false),
        ("agy", "gemini", "hub", true),
        ("agy", "native", "hub", false),
        ("agy", "chat", "local", false),
        ("other", "native", "local", false),
        ("demo-cli", "native", "local", example),
        ("demo-cli", "native", "hub", false),
        ("demo-cli", "responses", "local", false),
        ("demo-cli", "gemini", "hub", false),
    ] {
        let mut p = local();
        p.app = app.into();
        p.protocol = protocol.into();
        p.custody = custody.into();
        p.balance_method = BalanceMethod::None;
        if protocol == "native" {
            p.base_url.clear();
        }
        let current = [Row::Current {
            provider: p.clone(),
        }];
        let history = [
            Row::History {
                provider: p.clone(),
                saved_at: 10,
                reason: "remove".into(),
            },
            Row::Retired { id: p.id.clone() },
        ];
        assert_eq!(p.route().is_some(), allowed);
        assert_eq!(validate::records(&current).is_ok(), allowed);
        assert_eq!(validate::records(&history).is_ok(), allowed);
        let account = json!({"id":p.account_id,"app":p.app,"custody":p.custody,
            "kind":if protocol=="native" {"native"} else {"api_key"}});
        assert_eq!(
            validate::references(&current, &json!({"accounts":[account]})).is_ok(),
            allowed
        );
        let dir = tempfile::tempdir().unwrap();
        let mut db = catalog::open(dir.path(), true).unwrap();
        let mut call = apply(Value::Null);
        call.capability = "provider.receive".into();
        call.role = agentdrome_plugin_sdk::Role::Node;
        call.hub_id = Some(Uuid::new_v4().to_string());
        call.input = json!({"port":9345,"providers":[p]});
        let accepted = allowed && custody == "hub";
        assert_eq!(crate::receive(&mut db, &call).is_ok(), accepted);
        assert_eq!(catalog::list(&db, "").unwrap().len(), usize::from(accepted));
    }
}

#[test]
fn assigned_records_retain_both_proofs_and_remain_bound_to_the_issuing_hub() {
    let temp = tempfile::tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    let mut db = catalog::open(temp.path(), true).unwrap();
    let p = assigned();
    let rows = vec![json!({"kind":"current","provider":p})];
    let page = migration::export(SCHEMA, &rows, &json!({})).unwrap();
    let mut call = apply(page);
    assert_eq!(restore(&mut ctx, &mut db, &call).unwrap()["received"], 1);
    assert_eq!(catalog::get(&db, &p.id).unwrap(), p);
    call.role = agentdrome_plugin_sdk::Role::Node;
    call.hub_id = Some(Uuid::new_v4().to_string());
    assert!(!crate::current(&p, &call));
    call.hub_id = p.assigned_by.clone();
    assert!(crate::current(&p, &call));
    for (key, bad) in [
        ("upstream_revision", json!(3)),
        ("assigned_by", json!(Uuid::new_v4().to_string())),
        ("base_url", json!("https://example.invalid")),
        ("balance_method", json!("deepseek")),
        ("account_id", json!("unknown")),
        ("api_key", json!("forbidden-test-value")),
    ] {
        let mut altered = rows.clone();
        altered[0]["provider"][key] = bad;
        let page = migration::export(SCHEMA, &altered, &json!({})).unwrap();
        assert!(restore(&mut ctx, &mut db, &apply(page)).is_err());
        assert_eq!(catalog::get(&db, &p.id).unwrap(), p);
    }
}

#[test]
fn accepts_legacy_tables_without_history_and_rejects_credentials_in_public_fields() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = catalog::open(dir.path(), true).unwrap();
    db.execute("DROP TABLE history", []).unwrap();
    let p = local();
    catalog::write(&db, &p).unwrap();
    let rows = State::read(&db).unwrap();
    assert_eq!(rows.summary["history"], 0);
    assert_eq!(rows.rows[0]["provider"]["balance_method"], "credit_grants");
    let mut request = apply(Value::Null);
    request.input = json!({});
    request.phase = Phase::Query;
    request.capability = "provider.snapshot".into();
    let data = snapshot(&mut db, &request).unwrap();
    assert_eq!(data["migration"]["summary"]["account_refs"], 1);
    assert!(!data.to_string().contains("api_key"));
    let mut bad = p.clone();
    bad.model = "Bearer synthetic-value".into();
    catalog::write(&db, &bad).unwrap();
    let error = snapshot(&mut db, &request).unwrap_err();
    assert!(!error.to_string().contains("synthetic-value"));
    let mut injected = json!(p);
    injected["token"] = json!("fixture");
    db.execute("UPDATE providers SET data=?1", [injected.to_string()])
        .unwrap();
    assert!(snapshot(&mut db, &request).is_err());
}

#[test]
fn current_references_require_matching_authority_historical_accounts_may_be_retired() {
    let active = local();
    let old = local();
    let records = vec![
        Row::Current {
            provider: active.clone(),
        },
        Row::Retired { id: old.id.clone() },
        Row::History {
            provider: old,
            saved_at: 5,
            reason: "remove".into(),
        },
    ];
    let public = json!({"accounts":[{"id":active.account_id,"kind":"api_key","custody":"local",
        "app":"codex","status":"unavailable"}]});
    validate::records(&records).unwrap();
    validate::references(&records, &public).unwrap();
    for (field, value) in [
        ("kind", "native"),
        ("app", "agy"),
        ("custody", "hub"),
        ("id", "other"),
    ] {
        let mut bad = public.clone();
        bad["accounts"][0][field] = json!(value);
        assert!(validate::references(&records, &bad).is_err());
    }
}

#[test]
fn rollback_on_partial_insert_keeps_destination_and_retry_starts_clean() {
    let temp = tempfile::tempdir().unwrap();
    let mut ctx = Context::for_test(temp.path());
    let mut db = catalog::open(temp.path(), true).unwrap();
    let prior = assigned();
    catalog::write(&db, &prior).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail AFTER INSERT ON retired BEGIN
        SELECT RAISE(ABORT,'simulated interruption'); END;",
    )
    .unwrap();
    let rows = vec![
        json!({"kind":"current","provider":assigned()}),
        json!({"kind":"retired","id":Uuid::new_v4().to_string()}),
    ];
    let first = migration::export(SCHEMA, &rows, &json!({"limit":1})).unwrap();
    let last = migration::export(SCHEMA, &rows, &json!({"cursor":first["next"]})).unwrap();
    let ack = restore(&mut ctx, &mut db, &apply(first)).unwrap();
    assert_eq!(ack["complete"], false);
    assert_eq!(catalog::list(&db, "").unwrap(), vec![prior.clone()]);
    assert!(restore(&mut ctx, &mut db, &apply(last.clone())).is_err());
    assert_eq!(catalog::list(&db, "").unwrap(), vec![prior]);
    db.execute("DROP TRIGGER fail", []).unwrap();
    let ack = restore(&mut ctx, &mut db, &apply(last)).unwrap();
    assert_eq!(ack["complete"], true);
    assert_eq!(State::read(&db).unwrap().rows, rows);
}
