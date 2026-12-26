use agentdrome_agent_adapter::testing::Fixture;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    fs,
    path::Path,
};

fn fixture(root: &Path) -> Fixture<'_> {
    Fixture {
        root,
        app: "",
        exe: env!("CARGO_BIN_EXE_agentdrome-importer"),
    }
}

fn snapshot(path: &Path) {
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE providers(id TEXT,app_type TEXT,name TEXT,settings_config TEXT,meta TEXT)",
    )
    .unwrap();
    let responses = json!({"auth":{"OPENAI_API_KEY":"do-not-copy"},"config":
        "model='Fixture'\nmodel_provider='relay'\n[model_providers.relay]\nwire_api='responses'\nbase_url='https://example.invalid/v1'\nexperimental_bearer_token='do-not-copy'"});
    let records = [
        ("same", "codex", "Relay", responses.clone(), json!({})),
        ("same", "codex", "Repeated", responses.clone(), json!({})),
        (
            "chat",
            "codex",
            "Chat",
            responses,
            json!({"apiFormat":"openai_chat"}),
        ),
        (
            "native",
            "codex",
            "Official",
            json!({"config":"model='Native'","auth":{"tokens":{"refresh_token":"do-not-copy"}}}),
            json!({"providerType":"codex_oauth"}),
        ),
        (
            "same",
            "agy",
            "Gemini",
            json!({"config":{"model":{"name":"Synthetic"}},"env":{"GEMINI_API_KEY":"do-not-copy","GOOGLE_GEMINI_BASE_URL":"https://gemini.invalid"}}),
            json!({}),
        ),
        (
            "native",
            "agy",
            "Official",
            json!({"config":{"model":"Native"}}),
            json!({}),
        ),
        (
            "bad",
            "agy",
            "Secret URL",
            json!({"env":{"GEMINI_MODEL":"m","GEMINI_API_KEY":"do-not-copy","GOOGLE_GEMINI_BASE_URL":"https://gemini.invalid/?key=do-not-copy"}}),
            json!({}),
        ),
        ("unknown", "unrelated", "Other", json!({}), json!({})),
        (
            "malformed",
            "codex",
            "Bad TOML",
            json!({"config":"bad = do-not-copy"}),
            json!({}),
        ),
    ];
    for (id, app, name, settings, meta) in records {
        db.execute(
            "INSERT INTO providers VALUES(?1,?2,?3,?4,?5)",
            params![id, app, name, settings.to_string(), meta.to_string()],
        )
        .unwrap();
    }
}

fn account(record: &Value) -> Value {
    let native = record["kind"] == "native" || record["protocol"] == "native";
    json!({"id":record["id"],"app":record["app"],"name":record["name"],"custody":"local",
        "kind":if native {"native"} else {"api_key"},"revision":1,"status":if native {"login_required"} else {"unavailable"}})
}

fn provider(record: &Value) -> Value {
    let mut row = record.clone();
    row["account_id"] = record["id"].clone();
    row["custody"] = json!("local");
    row["assigned"] = json!(false);
    row["revision"] = json!(1);
    row
}

#[test]
fn imports_only_compatible_public_metadata_and_reports_replays() {
    let root = tempfile::tempdir().unwrap();
    let host = fixture(root.path());
    let path = root.path().join("snapshot with space?#.db");
    snapshot(&path);
    let original = fs::read(&path).unwrap();
    let inserted = RefCell::new(Vec::<Value>::new());
    let callback = |cap: &str, params: &Value| match cap {
        "account.list" => {
            json!({"accounts":inserted.borrow().iter().map(account).collect::<Vec<_>>()})
        }
        "provider.list" => {
            json!({"providers":inserted.borrow().iter().map(provider).collect::<Vec<_>>()})
        }
        "catalog.import" => {
            assert!(inserted.borrow().is_empty(), "replayed an existing import");
            let records = params["records"].as_array().unwrap();
            assert!(!params.to_string().contains("do-not-copy"));
            for row in records {
                assert_eq!(row.as_object().unwrap().len(), 6);
                assert_eq!(
                    uuid::Uuid::parse_str(row["id"].as_str().unwrap())
                        .unwrap()
                        .get_version_num(),
                    8
                );
                assert!(matches!(
                    row["protocol"].as_str(),
                    Some("gemini" | "responses" | "native")
                ));
            }
            *inserted.borrow_mut() = records.clone();
            json!({"inserted":records.len(),"duplicates":0,"duplicates_id":[]})
        }
        _ => panic!("unexpected capability {cap}"),
    };
    let cap = "migration.providers";
    let input = json!({"path":path});
    let dry = host.invoke(cap, "preview", input.clone(), Value::Null, callback);
    assert!(dry["error"].is_null(), "{dry}");
    assert_eq!(dry["result"]["dry_run"], true);
    assert_eq!(dry["result"]["matched"], 4, "{dry}");
    assert_eq!(dry["result"]["skipped"], 4);
    assert_eq!(dry["result"]["duplicates"], 1);
    assert!(!dry.to_string().contains("do-not-copy"));
    let result = host.invoke(cap, "apply", input, dry["result"].clone(), callback);
    assert_eq!(result["result"]["inserted"], 0);
    assert!(inserted.borrow().is_empty());
    let input = json!({"path":path,"dry_run":false});
    let preview = host.invoke(cap, "preview", input.clone(), Value::Null, callback);
    let result = host.invoke(
        cap,
        "apply",
        input.clone(),
        preview["result"].clone(),
        callback,
    );
    assert_eq!(result["result"]["inserted"], 4, "{result}");
    assert_eq!(result["result"]["rebind_required"], 4);
    assert_eq!(result["result"]["verified"], 4);
    assert_eq!(result["result"]["before"]["accounts"], 0);
    assert_eq!(result["result"]["after"]["providers"], 4);
    assert_eq!(
        result["result"]["after"],
        result["result"]["expected_after"]
    );
    assert!(!result.to_string().contains("do-not-copy"));
    let again = host.invoke(cap, "preview", input.clone(), Value::Null, callback);
    assert_eq!(again["result"]["matched"], 0);
    assert_eq!(again["result"]["duplicates"], 5);
    let result = host.invoke(cap, "apply", input, again["result"].clone(), callback);
    assert_eq!(result["result"]["inserted"], 0);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn refuses_active_database_and_invalidates_changed_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let host = fixture(root.path());
    let path = root.path().join("snapshot.db");
    snapshot(&path);
    let input = json!({"path":path,"dry_run":false,"app":"agy"});
    let cap = "migration.providers";
    let read_only = |name: &str, _: &Value| {
        if name == "account.list" {
            return json!({"accounts":[]});
        }
        assert_eq!(name, "provider.list");
        json!({"providers":[]})
    };
    let preview = host.invoke(cap, "preview", input.clone(), Value::Null, read_only);
    assert_eq!(preview["result"]["matched"], 2);
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE providers SET name='Changed'", [])
        .unwrap();
    let result = host.invoke(
        cap,
        "apply",
        input.clone(),
        preview["result"].clone(),
        read_only,
    );
    assert!(result["error"].is_object());
    fs::write(root.path().join("snapshot.db-wal"), "test").unwrap();
    let blocked = host.invoke(cap, "preview", input, Value::Null, |_, _| panic!());
    assert!(blocked["error"].is_object());
}

#[test]
fn retired_ids_prevent_reimport_and_invalidate_stale_previews() {
    let root = tempfile::tempdir().unwrap();
    let host = fixture(root.path());
    let path = root.path().join("snapshot.db");
    snapshot(&path);
    let input = json!({"path":path,"dry_run":false,"app":"agy"});
    let cap = "migration.providers";
    let initial = host.invoke(
        cap,
        "preview",
        input.clone(),
        Value::Null,
        |_, _| json!({"accounts":[],"providers":[]}),
    );
    let ids: Vec<_> = initial["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["status"] == "matched")
        .map(|row| row["id"].clone())
        .collect();
    assert_eq!(ids.len(), 2);
    let retired = |name: &str, _: &Value| {
        if name == "account.list" {
            return json!({"accounts":[]});
        }
        assert_eq!(name, "provider.list");
        json!({"providers":[],"retired":ids})
    };
    let stale = host.invoke(
        cap,
        "apply",
        input.clone(),
        initial["result"].clone(),
        retired,
    );
    assert!(stale["error"].is_object());
    let preview = host.invoke(cap, "preview", input.clone(), Value::Null, retired);
    let result = host.invoke(
        cap,
        "apply",
        input.clone(),
        preview["result"].clone(),
        retired,
    );
    assert_eq!(result["result"]["duplicates"], 2);
    assert_eq!(result["result"]["rebind_required"], 0);
    assert_eq!(result["result"]["inserted"], 0);
    let malformed = host.invoke(
        cap,
        "preview",
        input,
        Value::Null,
        |_, _| json!({"accounts":[],"providers":[],"retired":[7]}),
    );
    assert!(malformed["error"].is_object());
}

#[test]
fn accounts_use_only_the_public_projection_and_recheck_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let host = fixture(root.path());
    let path = root.path().join("account-snapshot.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE accounts(id TEXT PRIMARY KEY,provider TEXT,label TEXT,enabled INTEGER,
          email TEXT, credentials_enc TEXT);
         INSERT INTO accounts VALUES ('hidden-source','codex','Public',1,'hidden-email','hidden-blob');"
    ).unwrap();
    drop(db);
    let input = json!({"path":path,"dry_run":false});
    let cap = "migration.accounts";
    let read = |name: &str, _: &Value| {
        assert_eq!(name, "account.list");
        json!({"accounts":[],"retired":[]})
    };
    let frame = host.invoke(cap, "preview", input.clone(), Value::Null, read);
    assert!(frame["error"].is_null(), "{frame}");
    assert!(!frame.to_string().contains("hidden"));
    let preview = &frame["result"];
    let id = &preview["items"][0]["id"];
    let apply = |inserted, visible| {
        let committed = Cell::new(false);
        host.invoke(cap,"apply",input.clone(),preview.clone(),|name,body| match name {
        "account.list" if committed.get() && visible=>json!({"accounts":[account(&preview["items"][0])]}),
        "account.import"=>{
            committed.set(true);
            assert_eq!(*body,json!({"accounts":[{"id":id,"app":"codex","name":"Public","kind":"native"}]}));
            json!({"inserted":inserted})
        }
        _=>read(name,body)
    })
    };
    assert_eq!(apply(1, true)["result"]["inserted"], 1);
    assert!(apply(0, true)["error"].is_object());
    assert!(
        apply(1, false)["error"].is_object(),
        "count alone cannot prove a write"
    );
    for catalog in [
        json!({"accounts":[{"id":id}],"retired":[]}),
        json!({"accounts":[],"retired":[id]}),
        json!({"accounts":[],"retired":[3]}),
    ] {
        let stale = host.invoke(cap, "apply", input.clone(), preview.clone(), |name, _| {
            assert_eq!(name, "account.list");
            catalog.clone()
        });
        assert!(stale["error"].is_object());
    }
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE accounts SET label='Another'", [])
        .unwrap();
    let stale = host.invoke(cap, "apply", input, preview.clone(), read);
    assert!(stale["error"].is_object());
}

#[test]
fn unsupported_index_fields_and_generated_labels_never_enter_the_account_plan() {
    let root = tempfile::tempdir().unwrap();
    let host = fixture(root.path());
    let path = root.path().join("accounts.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE accounts(id TEXT,provider TEXT,enabled INTEGER,private_info TEXT,
          label TEXT GENERATED ALWAYS AS (private_info) VIRTUAL);
         INSERT INTO accounts VALUES('source-id','agy',1,'private-fixture');",
        )
        .unwrap();
    let frame = host.invoke(
        "migration.accounts",
        "preview",
        json!({"path":path}),
        Value::Null,
        |name, _| {
            assert_eq!(name, "account.list");
            json!({"accounts":[],"retired":[]})
        },
    );
    assert_eq!(frame["result"]["matched"], 1, "{frame}");
    assert!(!frame.to_string().contains("private-fixture"));
    let invalid = root.path().join("accounts.json");
    fs::write(
        &invalid,
        r#"{"version":"2.0","accounts":[],"private-fixture":"unrelated"}"#,
    )
    .unwrap();
    let frame = host.invoke(
        "migration.accounts",
        "preview",
        json!({"path":invalid,"source":"cockpit-tools","app":"agy"}),
        Value::Null,
        |_, _| panic!("unrecognized input reached the catalog"),
    );
    assert!(frame["error"].is_object());
    assert!(!frame.to_string().contains("private-fixture"));
}
