use super::*;
use crate::registry;
use crate::registry::vault::fixture as tempdir;
use agentdrome_plugin_sdk::{Context, Role};
use rusqlite::params;
use std::{fs, path::Path};

const OWNER: &str = "43b6ec5e-4809-4664-922f-d064be2932b7";
const DEVICE: &str = "b7c566ed-9d4f-430b-8a7e-aafd431e8994";
const OLD: &str = "f2399db5-a907-408e-87e1-f95fd2651b07";
const PLACEHOLDER: &str = "2d3d1bc7-d081-4e4f-b757-3b2fbb42391d";
const KEY: &str = "synthetic-local-only";

fn call(capability: &str, phase: Phase, input: Value) -> Call {
    Call {
        capability: capability.into(),
        node: OWNER.into(),
        local_node: OWNER.into(),
        app: String::new(),
        instance: "default".into(),
        hub_id: None,
        role: Role::Hub,
        phase,
        input,
        preview: None,
    }
}

fn invoke(dir: &Path, call: &Call) -> Result<Value> {
    registry::handle(&mut Context::for_test(dir), call)
}

fn save(dir: &Path, input: Value) -> Result<Value> {
    ensure!(
        std::env::var_os("AGENTDROME_VAULT_KEY_FILE").is_none(),
        "test requires local vault"
    );
    let mut edit = call("account.save", Phase::Preview, input);
    edit.preview = Some(invoke(dir, &edit)?);
    edit.phase = Phase::Apply;
    invoke(dir, &edit)
}

fn key_account(dir: &Path) -> Result<Value> {
    save(
        dir,
        json!({"name":"API", "app":"codex", "kind":"api_key",
        "custody":"local", "api_key":KEY, "group":"Demo","tags":["second","first"]}),
    )
}

fn resolve(dir: &Path, id: &Value) -> Result<Value> {
    invoke(
        dir,
        &call("account.resolve", Phase::Query, json!({"id":id})),
    )
}

fn snapshot(dir: &Path) -> Result<Value> {
    invoke(dir, &call("account.snapshot", Phase::Query, json!({})))
}

fn apply(dir: &Path, page: &Value) -> Result<Value> {
    invoke(
        dir,
        &call("account.restore", Phase::Apply, json!({"page":page})),
    )
}

fn native(dir: &Path) -> Result<Value> {
    save(
        dir,
        json!({"name":"Official", "app":"agy", "kind":"native", "custody":"local"}),
    )
}

#[test]
fn catalog_and_handoff_accept_only_registered_local_native_example_accounts() -> Result<()> {
    let source = tempdir()?;
    let root = source.path();
    let enabled = agentdrome_native_spec::lookup("demo-cli").is_some();
    for (kind, custody) in [("api_key", "hub"), ("api_key", "local"), ("native", "hub")] {
        let mut edit = json!({"app":"demo-cli","name":"Demo","kind":kind,"custody":custody});
        if kind == "api_key" {
            edit["api_key"] = json!(KEY);
        }
        assert!(save(root, edit).is_err());
        let row =
            json!({"id":PLACEHOLDER,"name":"Demo","app":"demo-cli","kind":kind,"custody":custody});
        let import = call("account.import", Phase::Apply, json!({"accounts":[row]}));
        assert!(invoke(root, &import).is_err());
        let mut row = row;
        row["revision"] = json!(1);
        row["status"] = json!(if kind == "api_key" {
            "unavailable"
        } else {
            "login_required"
        });
        row["nodes"] = json!([]);
        assert!(validate::account(&serde_json::from_value(row)?, Role::Hub).is_err());
    }
    let mut form = json!({"app":"demo-cli","name":"Demo","kind":"native","custody":"local"});
    let mut import = form.clone();
    import["id"] = json!(PLACEHOLDER);
    let request = call("account.import", Phase::Apply, json!({"accounts":[import]}));
    assert_eq!(invoke(root, &request).is_ok(), enabled);
    let created = save(root, form.clone());
    assert_eq!(created.is_ok(), enabled);
    if !enabled {
        assert_eq!(snapshot(root)?["total"], 0);
        return Ok(());
    }
    let id = created?["id"].clone();
    form["id"] = id.clone();
    form["name"] = json!("Edited");
    assert_eq!(save(root, form.clone())?["revision"], 2);
    form["nodes"] = json!([DEVICE]);
    assert!(save(root, form).is_err());
    assert!(resolve(root, &id).is_err());
    let page = snapshot(root)?;
    assert_eq!(page["total"], 2);
    let dest = tempdir()?;
    apply(dest.path(), &page)?;
    assert_eq!(snapshot(dest.path())?["rows"], page["rows"]);
    Ok(())
}

#[test]
fn local_private_scope_and_empty_store_require_confirmation() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let empty = snapshot(root)?;
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["migration"]["required"], json!([FEATURE]));
    let query = call("account.snapshot", Phase::Query, json!({}));
    let restore = call("account.restore", Phase::Apply, json!({"page":empty}));
    for origin in [query, restore] {
        for i in 0..6 {
            let mut request = origin.clone();
            match i {
                0 => request.local_node.clear(),
                1 => request.node = DEVICE.into(),
                2 => request.app = "agy".into(),
                3 => request.instance = "other".into(),
                4 => request.phase = Phase::Preview,
                _ => request.input["other"] = json!(true),
            }
            assert!(invoke(root, &request).is_err());
        }
    }
    assert_eq!(fs::read_dir(root)?.count(), 0);
    assert_eq!(apply(root, &empty)?["complete"], true);
    #[cfg(not(any(windows, target_os = "macos")))]
    assert_eq!(fs::metadata(root.join("vault.key"))?.len(), 32);
    assert_eq!(snapshot(root)?, empty);
    #[cfg(any(windows, target_os = "macos"))]
    {
        let path = root.join("vault.key");
        assert!(fs::metadata(&path)?.len() > 32);
        registry::vault::Vault::load(root, false)?;
        fs::write(&path, [7u8; 32])?;
        assert!(snapshot(root).is_err());
        assert!(apply(root, &empty).is_err());
        assert_eq!(fs::read(&path)?, [7u8; 32]);
    }
    Ok(())
}

#[test]
fn equal_public_data_does_not_preserve_authorization_in_either_direction() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    let api = key_account(a)?;
    let page = snapshot(a)?;
    assert_eq!(page["migration"]["summary"]["ready"], 1);
    assert_eq!(page["rows"][0]["account"]["status"], "unavailable");
    assert!(!page.to_string().contains(KEY));
    assert!(!page.to_string().contains("secret"));
    apply(b, &page)?;
    let inactive = snapshot(b)?;
    assert_eq!(inactive["migration"]["summary"]["ready"], 0);
    assert_eq!(inactive["snapshot"], page["snapshot"]);
    assert_eq!(inactive["rows"], page["rows"]);
    assert!(resolve(b, &api["id"]).is_err());
    assert_eq!(resolve(a, &api["id"])?["api_key"], KEY);
    let old_vault = fs::read(a.join("vault.key"))?;
    assert_ne!(old_vault, fs::read(b.join("vault.key"))?);

    // The formerly active owner still has the same revision and its own key.
    // Returning the inactive rows must not skip erasing that old authorization.
    apply(a, &inactive)?;
    assert_eq!(snapshot(a)?, inactive);
    assert_eq!(old_vault, fs::read(a.join("vault.key"))?);
    let db = connection(a, false)?;
    store::verify_inactive(&db)?;
    assert!(resolve(a, &api["id"]).is_err());
    let mut edit =
        json!({"id":api["id"],"name":"API","kind":"api_key","app":"codex","custody":"local"});
    assert!(save(a, edit.clone()).is_err());
    edit["api_key"] = json!("synthetic-replacement");
    let ready = save(a, edit)?;
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["revision"], 2);
    assert_eq!(ready["tags"], api["tags"]);
    assert_eq!(resolve(a, &api["id"])?["api_key"], "synthetic-replacement");
    assert!(resolve(b, &api["id"]).is_err());
    Ok(())
}

fn hub_registry(root: &Path) -> Result<()> {
    native(root)?;
    let hub = save(
        root,
        json!({"name":"Hub", "app":"codex", "kind":"api_key", "custody":"hub",
        "api_key":KEY, "nodes":[DEVICE], "group":"Main", "tags":["group-2","group-1"]}),
    )?;
    let mut db = connection(root, true)?;
    let tx = db.transaction()?;
    let mut account = registry::get(&tx, hub["id"].as_str().unwrap())?;
    let previous = account.clone();
    account.revision += 1;
    account.expiry.insert(DEVICE.into(), 1_600_000_000);
    tx.execute(
        "UPDATE accounts SET public=?1 WHERE id=?2",
        params![serde_json::to_string(&account)?, account.id],
    )?;
    registry::assignment::record(
        &tx,
        &call("account.assign", Phase::Apply, json!({})),
        Some(&previous),
        Some(&account),
    )?;
    tx.execute("INSERT INTO retired VALUES(?1)", [OLD])?;
    tx.commit()?;
    invoke(
        root,
        &call(
            "account.import",
            Phase::Apply,
            json!({"accounts":[
                {"id":PLACEHOLDER,"name":"Imported","kind":"api_key","app":"agy"}
            ]}),
        ),
    )?;
    Ok(())
}

#[test]
fn preserves_order_tombstones_expiry_and_audit_across_interrupted_pages() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    hub_registry(a)?;
    let displaced = key_account(b)?;
    let exported = snapshot(a)?;
    assert_eq!(
        exported["migration"]["summary"],
        json!({
            "accounts":3, "native":1, "api_keys":2, "ready":1,"reauthorize":2,
            "retired":1,"assignments":2,"grants":1
        })
    );
    let mut cursor = Value::Null;
    loop {
        let page = invoke(
            a,
            &call(
                "account.snapshot",
                Phase::Query,
                json!({"limit":2, "cursor":cursor}),
            ),
        )?;
        let receipt = apply(b, &page)?;
        assert_eq!(receipt, apply(b, &page)?);
        assert!(!page.to_string().contains(KEY));
        cursor = page["next"].clone();
        if cursor.is_null() {
            break;
        }
        assert_eq!(resolve(b, &displaced["id"])?["api_key"], KEY);
        let journal = fs::read_to_string(b.join("transfer/pages.jsonl"))?;
        assert!(
            !journal.contains(KEY) && !journal.contains("secret") && !journal.contains("vault")
        );
    }
    let actual = snapshot(b)?;
    assert_eq!(actual["rows"], exported["rows"]);
    assert_eq!(actual["rows"][0]["account"]["status"], "login_required");
    assert_eq!(
        actual["rows"][1]["account"]["expiry"][DEVICE],
        1_600_000_000
    );
    assert_eq!(actual["rows"][2]["account"]["id"], PLACEHOLDER);
    assert_eq!(actual["rows"][3]["id"], OLD);
    assert_eq!(actual["migration"]["summary"]["ready"], 0);
    assert_eq!(actual["rows"][5]["entry"]["event"], "renew");
    assert!(!b.join("transfer/pages.jsonl").exists());
    assert!(resolve(b, &displaced["id"]).is_err());
    assert!(
        invoke(
            b,
            &call(
                "account.import",
                Phase::Apply,
                json!({"accounts":[
                    {"id":OLD,"name":"Must stay retired","kind":"api_key","app":"codex"}
                ]})
            )
        )
        .is_err()
    );
    Ok(())
}

fn repack(page: &Value, limit: usize) -> Result<Value> {
    let mut result = migration::export(
        SCHEMA,
        page["rows"].as_array().unwrap(),
        &json!({"limit":limit}),
    )?;
    result["migration"] = page["migration"].clone();
    Ok(result)
}

#[test]
fn rejects_untyped_or_sensitive_fields_before_staging_even_with_valid_digest() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    hub_registry(a)?;
    let source = snapshot(a)?;
    for (field, value) in [
        ("api_key", json!(KEY)),
        ("secret", json!([1, 2, 3])),
        ("credentials", json!({})),
        ("revision", json!("1")),
        ("revision", json!(0)),
        ("kind", json!("unknown")),
        ("app", json!("unknown")),
        ("status", json!("ready")),
        ("group", json!("Authorization: xxx")),
        ("name", json!("sk-synthetic")),
        ("tags", json!(["one", "one"])),
        ("nodes", json!([DEVICE])),
    ] {
        let mut bad = source.clone();
        bad["rows"][0]["account"][field] = value;
        assert!(apply(b, &repack(&bad, 1)?).is_err(), "field {field}");
    }
    let mut bad = source.clone();
    bad["rows"][0]["secret"] = json!(KEY);
    assert!(apply(b, &repack(&bad, 1)?).is_err());
    for pointer in ["/required", "/summary/ready", "/summary/assignments"] {
        let mut bad = source.clone();
        *bad["migration"].pointer_mut(pointer).unwrap() = json!("unknown");
        assert!(apply(b, &bad).is_err());
    }
    let mut bad = source.clone();
    bad["ciphertext"] = json!(KEY);
    assert!(apply(b, &bad).is_err());
    assert_eq!(fs::read_dir(b)?.count(), 0);
    Ok(())
}

#[test]
fn verify_audit_relations_retired_names_and_grant_ownership_before_replacement() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    hub_registry(a)?;
    let before = key_account(b)?;
    let source = snapshot(a)?;
    for (pointer, new_value) in [
        ("/rows/3/id", json!(PLACEHOLDER)),
        ("/rows/5/entry/account_id", json!(PLACEHOLDER)),
        ("/rows/5/entry/revision", json!(3)),
        ("/rows/5/entry/previous_expiry", json!(1_500_000_000)),
        ("/rows/5/entry/expires_at", json!(1_500_000_000)),
        ("/rows/5/entry/actor", json!("not-a-node")),
        ("/rows/5/entry/id", json!(1)),
        ("/rows/5/entry/event", json!("grant")),
        ("/rows/1/account/nodes", json!([])),
    ] {
        let mut bad = source.clone();
        *bad.pointer_mut(pointer).unwrap() = new_value;
        assert!(apply(b, &repack(&bad, 100)?).is_err(), "path {pointer}");
    }
    let mut as_node = call("account.restore", Phase::Apply, json!({"page":source}));
    as_node.role = Role::Node;
    assert!(invoke(b, &as_node).is_err());
    assert_eq!(resolve(b, &before["id"])?["api_key"], KEY);
    Ok(())
}

#[test]
fn stale_destination_or_corrupt_journal_does_not_replace_active_accounts() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    native(a)?;
    key_account(a)?;
    let old = key_account(b)?;
    let first = repack(&snapshot(a)?, 1)?;
    let last = invoke(
        a,
        &call(
            "account.snapshot",
            Phase::Query,
            json!({"cursor": first["next"]}),
        ),
    )?;
    assert!(apply(b, &last).is_err());
    assert_eq!(apply(b, &first)?["complete"], false);
    let journal = b.join("transfer/pages.jsonl");
    fs::write(&journal, b"{}")?;
    assert!(apply(b, &last).is_err());
    assert_eq!(resolve(b, &old["id"])?["api_key"], KEY);

    apply(b, &first)?;
    native(b)?;
    assert!(apply(b, &last).is_err());
    assert_eq!(resolve(b, &old["id"])?["api_key"], KEY);
    apply(b, &first)?;
    let mut changed = last.clone();
    changed["rows"][0]["account"]["name"] = json!("Updated");
    assert!(apply(b, &changed).is_err());
    assert_eq!(resolve(b, &old["id"])?["api_key"], KEY);
    assert_eq!(apply(b, &last)?["complete"], true);
    assert_eq!(snapshot(b)?["rows"], snapshot(a)?["rows"]);
    Ok(())
}

#[test]
fn rollback_if_physical_readback_contains_credentials_or_different_rows() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    key_account(a)?;
    let old = native(b)?;
    let imported = snapshot(a)?;
    let db = connection(b, true)?;
    for statement in [
        "UPDATE accounts SET secret=X'1234'",
        "UPDATE accounts SET public=json_set(public,'$.status','ready')",
        "UPDATE accounts SET public=json_set(public,'$.name','Wrong')",
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER changed AFTER INSERT ON accounts BEGIN {statement}; END;"
        ))?;
        assert!(apply(b, &imported).is_err());
        assert_eq!(snapshot(b)?["rows"][0]["account"], old);
        assert!(!b.join("vault.key").exists());
        db.execute_batch("DROP TRIGGER changed")?;
    }
    apply(b, &imported)?;
    store::verify_inactive(&db)?;
    assert_eq!(snapshot(b)?["rows"], imported["rows"]);
    Ok(())
}

#[test]
fn missing_bad_or_mismatched_vault_and_unreadable_later_key_block_both_sides() -> Result<()> {
    let root = tempdir()?;
    let fresh = tempdir()?;
    let a = root.path();
    let first = key_account(a)?;
    let second = key_account(a)?;
    let empty = snapshot(fresh.path())?;
    let invalid = || {
        assert!(snapshot(a).is_err());
        assert!(apply(a, &empty).is_err());
    };
    let key = a.join("vault.key");
    let saved = a.join("saved.key");
    fs::rename(&key, &saved)?;
    invalid();
    assert!(!key.exists());
    fs::rename(&saved, &key)?;
    let bytes = fs::read(&key)?;
    fs::write(&key, b"broken")?;
    invalid();
    assert_eq!(fs::read(&key)?, b"broken");
    fs::write(&key, [7_u8; 32])?;
    invalid();
    #[cfg(any(windows, target_os = "macos"))]
    {
        // A well-formed envelope from a different registry must never
        // authenticate these rows. macOS also binds the reference to its home.
        registry::vault::Vault::load(fresh.path(), true)?;
        let other = fs::read(fresh.path().join("vault.key"))?;
        let db = a.join("accounts.sqlite3");
        let before = fs::read(&db)?;
        fs::write(&key, &other)?;
        #[cfg(windows)]
        registry::vault::Vault::load(a, false)?;
        #[cfg(target_os = "macos")]
        assert!(registry::vault::Vault::load(a, false).is_err());
        assert!(resolve(a, &first["id"]).is_err());
        assert!(resolve(a, &second["id"]).is_err());
        invalid();
        assert!(fs::read(&db)? == before);
        assert_eq!(fs::read(&key)?, other);
    }
    fs::write(&key, &bytes)?;
    assert_eq!(snapshot(a)?["migration"]["summary"]["ready"], 2);

    let db = connection(a, true)?;
    db.execute(
        "UPDATE accounts SET secret=X'12' WHERE id=?1",
        [second["id"].as_str().unwrap()],
    )?;
    invalid();
    assert_eq!(resolve(a, &first["id"])?["api_key"], KEY);
    db.execute(
        "UPDATE accounts SET secret=NULL WHERE id=?1",
        [second["id"].as_str().unwrap()],
    )?;
    invalid();
    assert_eq!(fs::read(&key)?, bytes);
    Ok(())
}

#[test]
fn incompatible_schema_or_credential_in_public_fields_never_exports() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let first = key_account(root)?;
    let second = native(root)?;
    let db = connection(root, true)?;
    let mut public = second.clone();
    public["name"] = json!(format!("test {KEY}"));
    let update = |public: Value| -> Result<()> {
        let account: Account = serde_json::from_value(public)?;
        db.execute(
            "UPDATE accounts SET public=?1 WHERE id=?2",
            params![serde_json::to_string(&account)?, account.id],
        )?;
        Ok(())
    };
    update(public)?;
    let error = snapshot(root).unwrap_err().to_string();
    assert!(!error.contains(KEY));
    update(second.clone())?;
    db.execute(
        "UPDATE accounts SET public=json_set(public,'$.other','deferred') WHERE id=?1",
        [first["id"].as_str().unwrap()],
    )?;
    assert!(snapshot(root).is_err());
    update(first)?;
    assert!(snapshot(root).is_ok());
    db.execute_batch("ALTER TABLE accounts ADD COLUMN credentials BLOB")?;
    assert!(snapshot(root).is_err());
    Ok(())
}

#[test]
fn missing_store_dangling_vault_and_invalid_empty_files_are_distinct() -> Result<()> {
    let source = tempdir()?;
    let root = source.path();
    let page = snapshot(root)?;
    fs::write(root.join("vault.key"), b"broken")?;
    assert!(snapshot(root).is_err());
    assert!(apply(root, &page).is_err());
    assert!(!root.join("accounts.sqlite3").exists());
    let target = tempdir()?;
    fs::write(target.path().join("accounts.sqlite3"), b"")?;
    assert!(snapshot(target.path()).is_err());
    assert!(apply(target.path(), &page).is_err());
    assert!(!target.path().join("vault.key").exists());
    Ok(())
}

#[test]
fn legacy_registry_does_not_gain_audit_table_before_publish() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    hub_registry(a)?;
    let old = key_account(b)?;
    let db = connection(b, true)?;
    db.execute_batch("DROP TABLE assignments")?;
    let has_audit = || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='assignments')",
            [],
            |r| r.get::<_, bool>(0),
        )
    };
    assert_eq!(snapshot(b)?["migration"]["summary"]["assignments"], 0);
    assert!(!has_audit()?);
    apply(b, &repack(&snapshot(a)?, 2)?)?;
    assert!(!has_audit()?);
    assert_eq!(resolve(b, &old["id"])?["api_key"], KEY);
    apply(b, &snapshot(a)?)?;
    assert!(has_audit()?);
    assert_eq!(snapshot(b)?["rows"], snapshot(a)?["rows"]);
    Ok(())
}

#[cfg(any(unix, windows))]
mod shared_files;

#[cfg(unix)]
#[test]
fn unrelated_files_and_stage_aliases_are_never_written() -> Result<()> {
    use std::os::unix::fs::symlink;
    let source = tempdir()?;
    let outside = tempdir()?;
    let file = outside.path().join("unrelated");
    fs::write(&file, b"unchanged")?;
    let page = snapshot(source.path())?;
    for name in [
        "accounts.sqlite3",
        "vault.key",
        "accounts.sqlite3-wal",
        "transfer",
        "transfer/pages.jsonl",
        "transfer/head.json",
    ] {
        let target = tempdir()?;
        let root = target.path();
        if name.starts_with("transfer/") {
            fs::create_dir(root.join("transfer"))?;
        }
        symlink(
            if name == "transfer" {
                outside.path()
            } else {
                &file
            },
            root.join(name),
        )?;
        assert!(apply(root, &page).is_err());
        assert_eq!(fs::read(&file)?, b"unchanged");
        assert_eq!(fs::read_dir(outside.path())?.count(), 1);
    }
    let target = tempdir()?;
    fs::create_dir(target.path().join("transfer"))?;
    fs::hard_link(&file, target.path().join("transfer/pages.jsonl"))?;
    assert!(apply(target.path(), &page).is_err());
    assert_eq!(fs::read(&file)?, b"unchanged");
    Ok(())
}

#[test]
fn rejects_matching_column_names_with_incompatible_keys_or_nullability() -> Result<()> {
    let src = tempdir()?;
    native(src.path())?;
    let page = snapshot(src.path())?;
    for sql in [
        "DROP TABLE accounts; CREATE TABLE accounts(id TEXT, public TEXT NOT NULL, secret BLOB)",
        "DROP TABLE accounts; CREATE TABLE accounts(id TEXT PRIMARY KEY, public TEXT, secret BLOB)",
        "DROP TABLE retired; CREATE TABLE retired(id TEXT)",
        "DROP TABLE assignments; CREATE TABLE assignments(
            id INTEGER, at INTEGER NOT NULL, actor TEXT NOT NULL, account_id TEXT NOT NULL,
            revision INTEGER NOT NULL, node TEXT NOT NULL, event TEXT NOT NULL,
            previous_expiry INTEGER, expires_at INTEGER)",
    ] {
        let destination = tempdir()?;
        let dir = destination.path();
        let db = connection(dir, true)?;
        db.execute_batch(sql)?;
        assert!(snapshot(dir).is_err());
        assert!(apply(dir, &page).is_err());
        assert_eq!(
            db.query_row("SELECT count(*) FROM accounts", [], |r| r.get::<_, i64>(0))?,
            0
        );
    }
    Ok(())
}

#[test]
fn imported_long_labels_can_be_reauthorized_without_renaming() -> Result<()> {
    let original = tempdir()?;
    let next = tempdir()?;
    let name = "样例".repeat(38);
    invoke(
        original.path(),
        &call(
            "account.import",
            Phase::Apply,
            json!({
                "accounts":[{"id":PLACEHOLDER,"name":name,"app":"codex","kind":"api_key"}]
            }),
        ),
    )?;
    apply(next.path(), &snapshot(original.path())?)?;
    let mut fields = json!({"id":PLACEHOLDER,"name":name,"app":"codex","kind":"api_key",
        "if_revision":1, "custody":"local","api_key":KEY});
    let renewed = save(next.path(), fields.clone())?;
    assert_eq!(renewed["status"], "ready");
    assert_eq!(renewed["name"], name);
    fields["name"] = json!("新名称".repeat(20));
    fields["if_revision"] = renewed["revision"].clone();
    assert!(save(next.path(), fields).is_err());
    Ok(())
}
