//! Exercise the registry and SDK journal with hard links in disposable stores.
use super::*;

#[test]
fn shared_registry_files_block_both_directions_before_writes() -> Result<()> {
    let source = tempdir()?;
    let empty = snapshot(source.path())?;
    for name in [
        "accounts.sqlite3",
        "vault.key",
        "accounts.sqlite3-journal",
        "accounts.sqlite3-wal",
        "accounts.sqlite3-shm",
    ] {
        let target = tempdir()?;
        let dir = target.path();
        key_account(dir)?;
        let file = dir.join(name);
        if !file.exists() {
            fs::write(&file, b"")?;
        }
        let copy = dir.join("other-name");
        fs::hard_link(&file, &copy)?;
        let original = fs::read(&copy)?;
        let database = fs::read(dir.join("accounts.sqlite3"))?;
        assert!(snapshot(dir).is_err(), "accepted shared {name}");
        assert!(apply(dir, &empty).is_err(), "restored shared {name}");
        assert!(fs::read(&copy)? == original && fs::read(&file)? == original);
        assert!(fs::read(dir.join("accounts.sqlite3"))? == database);
        assert!(!dir.join("transfer").exists());
    }
    Ok(())
}

#[test]
fn shared_staging_files_block_first_page_and_resume_without_writing() -> Result<()> {
    let source = tempdir()?;
    let target = tempdir()?;
    let (a, b) = (source.path(), target.path());
    hub_registry(a)?;
    let old = key_account(b)?;
    let first = repack(&snapshot(a)?, 1)?;
    let next = invoke(
        a,
        &call(
            "account.snapshot",
            Phase::Query,
            json!({"cursor":first["next"],"limit":1}),
        ),
    )?;
    assert!(!next["next"].is_null());
    let staging = b.join("transfer");
    fs::create_dir(&staging)?;
    let other = b.join("unrelated");
    fs::write(&other, b"unchanged")?;
    for name in ["pages.jsonl", "head.json"] {
        let shared = staging.join(name);
        fs::hard_link(&other, &shared)?;
        let result = apply(b, &first);
        assert!(fs::read(&other)? == b"unchanged", "changed shared {name}");
        assert!(result.is_err(), "accepted shared {name}");
        fs::remove_file(shared)?;
    }
    assert_eq!(apply(b, &first)?["complete"], false);
    let journal = staging.join("pages.jsonl");
    let head = staging.join("head.json");
    let before = (fs::read(&journal)?, fs::read(&head)?);
    for file in [&journal, &head] {
        let alias = b.join("other-name");
        fs::hard_link(file, &alias)?;
        assert!(apply(b, &next).is_err());
        assert!((fs::read(&journal)?, fs::read(&head)?) == before);
        fs::remove_file(alias)?;
    }
    assert_eq!(apply(b, &next)?["complete"], false);
    assert_eq!(resolve(b, &old["id"])?["api_key"], KEY);
    Ok(())
}
