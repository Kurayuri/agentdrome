use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

fn source() -> (TempDir, PathBuf, Value) {
    let dir = tempfile::tempdir().unwrap();
    mode(dir.path(), 0o700);
    let path = dir.path().join("source.json");
    let data = json!({"schema":1,"source":"example","plugins":[{
        "file":"program","sha256":"a".repeat(64),"manifest":{
            "id":"example","name":"Example","version":"1.0.0","protocol":1,
            "capabilities":[{"id":"example.test","title":"Example","effect":"read"}]
        }
    }]});
    fs::write(&path, data.to_string()).unwrap();
    mode(&path, 0o600);
    (dir, path, data)
}

#[test]
fn listing_needs_no_executable_and_versions_are_explicit() {
    let (_tmp, path, mut data) = source();
    let mut other = data["plugins"][0].clone();
    other["manifest"]["version"] = json!("2.0.0-rc.1");
    data["plugins"].as_array_mut().unwrap().push(other);
    fs::write(&path, data.to_string()).unwrap();
    let index = Index::read(&path).unwrap();
    let list = index.list();
    assert_eq!(list["plugins"].as_array().unwrap().len(), 2);
    assert_eq!(list["programs_checked"], false);
    assert!(index.select("example", "latest").is_err());
}

#[test]
fn catalog_accepts_empty_or_declared_injections_only_at_the_capability_level() {
    let (_tmp, path, mut data) = source();
    let read = |value: &Value| {
        fs::write(&path, value.to_string()).unwrap();
        Index::read(&path)
    };
    let legacy = read(&data).unwrap().list();
    let manifest = &mut data["plugins"][0]["manifest"];
    manifest["capabilities"][0]["inject"] = json!([]);
    let explicit = read(&data).unwrap().list();
    assert_eq!(legacy["plugins"], explicit["plugins"]);
    assert_ne!(legacy["index_sha256"], explicit["index_sha256"]);
    for field in ["inject", "unknown"] {
        let mut bad = data.clone();
        bad["plugins"][0]["manifest"][field] = json!([]);
        assert!(read(&bad).is_err());
    }
    let mut bad = data.clone();
    bad["plugins"][0]["manifest"]["capabilities"][0]["unknown"] = json!([]);
    assert!(read(&bad).is_err());
    let duplicate = data
        .to_string()
        .replace(r#""inject":[]"#, r#""inject":[],"inj\u0065ct":[]"#);
    fs::write(&path, duplicate).unwrap();
    assert!(Index::read(&path).is_err());

    data["plugins"][0]["manifest"]["requires"] = json!(["usage.read", "quota.read"]);
    for (inject, valid) in [
        (json!(["usage.read"]), true),
        (json!(["usage.read", "usage.read"]), false),
        (json!(["unknown.read"]), false),
    ] {
        data["plugins"][0]["manifest"]["capabilities"][0]["inject"] = inject;
        let listing = read(&data).unwrap().list();
        assert_eq!(listing["plugins"][0]["contract_valid"], valid);
        assert_eq!(listing["executed"], false);
    }
}

#[test]
fn ambiguous_unknown_and_escaping_names_are_rejected() {
    let (_tmp, path, data) = source();
    let rejects = |raw: String| {
        fs::write(&path, raw).unwrap();
        assert!(Index::read(&path).is_err());
    };
    for file in [
        "../program",
        "/program",
        "sub/program",
        "https://example.invalid/p",
        ".",
        "..",
        "source.json",
    ] {
        let mut bad = data.clone();
        bad["plugins"][0]["file"] = json!(file);
        rejects(bad.to_string());
    }
    for field in ["unknown", "grant"] {
        let mut bad = data.clone();
        bad["plugins"][0]["manifest"][field] = json!("undeclared");
        rejects(bad.to_string());
    }
    let mut duplicate = data.clone();
    duplicate["plugins"]
        .as_array_mut()
        .unwrap()
        .push(data["plugins"][0].clone());
    rejects(duplicate.to_string());
    rejects(
        data.to_string()
            .replace("\"schema\":1", "\"schema\":1,\"sche\\u006da\":1"),
    );
    rejects(data.to_string().replace(
        "\"effect\":\"read\"",
        "\"effect\":\"read\",\"input_schema\":{\"type\":\"object\",\"type\":\"string\"}",
    ));
}

#[test]
fn neither_index_nor_program_may_be_linked_or_shared_writable() {
    let (dir, path, _) = source();
    let program = dir.path().join("program");
    let other = dir.path().join("other");
    let select = || Index::read(&path).unwrap().select("example", "1.0.0");
    fs::write(&program, "fixture").unwrap();
    mode(&program, 0o600);
    assert!(select().is_ok());
    mode(&program, 0o664);
    assert!(select().is_err());
    mode(&program, 0o600);
    fs::hard_link(&program, &other).unwrap();
    assert!(select().is_err());
    fs::remove_file(&program).unwrap();
    symlink(&other, &program).unwrap();
    assert!(select().is_err());
    fs::remove_file(&program).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &program, rustix::fs::Mode::RUSR).unwrap();
    assert!(select().is_err());
    let alias = dir.path().join("alias");
    symlink(&path, &alias).unwrap();
    assert!(Index::read(&alias).is_err());
    mode(&path, 0o666);
    assert!(Index::read(&path).is_err());
    mode(&path, 0o600);
    mode(dir.path(), 0o770);
    assert!(Index::read(&path).is_err());
}

#[test]
fn approval_is_all_or_nothing_even_for_local_rpc() {
    let (_tmp, index, _) = source();
    let mut request = Install {
        index,
        id: "example".into(),
        version: "1.0.0".into(),
        sha256: None,
        expect: None,
        trust: false,
        apply: false,
    };
    for mask in 0..16 {
        request.apply = mask & 1 != 0;
        request.trust = mask & 2 != 0;
        request.sha256 = (mask & 4 != 0).then(|| "a".repeat(64));
        request.expect = (mask & 8 != 0).then(|| "f".repeat(64));
        assert_eq!(request.validate().is_ok(), matches!(mask, 0 | 15));
    }
    request.expect = Some("f".repeat(63));
    assert!(request.validate().is_err());
}
