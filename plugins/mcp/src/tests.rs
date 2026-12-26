use super::*;
use crate::{
    catalog::{Database, Install, Pending, Program, Server, Target, Transport},
    files::{Location, digest, find_program},
    native::Document,
};
use agentdrome_plugin_sdk::{Phase, Role, Visibility};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

fn http(id: &str) -> Server {
    Server {
        id: id.into(),
        revision: 1,
        transport: Transport::Http,
        url: Some("https://example.invalid/mcp".into()),
        command: None,
        bearer_token_env_var: None,
        env_vars: vec![],
    }
}

fn installed(id: &str) -> Install {
    Install {
        server: http(id),
        enabled: true,
        program: None,
    }
}

fn permissions(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn fixture() -> TempDir {
    let tmp = tempfile::tempdir().unwrap();
    permissions(tmp.path(), 0o700);
    tmp
}

fn call(name: &str, phase: Phase, input: Value) -> Call {
    Call {
        app: "codex".into(),
        instance: "default".into(),
        role: Role::Standalone,
        node: "localhost".into(),
        local_node: "localhost".into(),
        hub_id: None,
        capability: format!("mcp.{name}"),
        phase,
        input,
        preview: None,
    }
}

fn run_at(root: &Path, call: &Call) -> Result<Value> {
    run(
        &Context::for_test(root),
        call,
        Target::Codex,
        Location::at(root.join("client"), Target::Codex)?,
    )
}

fn save(root: &Path, id: &str) -> Value {
    let mut server = http(id);
    server.revision = 0;
    let mut c = call("save", Phase::Preview, json!(server));
    c.preview = Some(run_at(root, &c).unwrap());
    c.phase = Phase::Apply;
    let confirmed = run_at(root, &c).unwrap();
    json!({"id":id,"revision":confirmed["revision"],"action":"enable"})
}

#[test]
fn local_only_manifest_and_strict_reference_fields() {
    let m = manifest::manifest();
    assert!(m.permissions.is_empty() && m.requires.is_empty());
    for c in &m.capabilities {
        assert_eq!(c.visibility, Visibility::Local);
        assert_eq!(c.input_schema["additionalProperties"], false);
    }
    let tmp = fixture();
    let mut ctx = Context::for_test(tmp.path());
    let mut c = call("list", Phase::Query, json!({}));
    c.node = "peer".into();
    assert!(handle(&mut ctx, &c).is_err());
    c.node.clone_from(&c.local_node);
    c.app.clear();
    assert!(handle(&mut ctx, &c).is_err());
    let mut server = http("docs");
    server.bearer_token_env_var = Some("MCP_DOCS_TOKEN".into());
    assert!(server.validate().is_ok());
    assert!(server.supported(Target::Codex) && !server.supported(Target::Agy));
    for url in [
        "http://127.0.0.1:8765/mcp",
        "http://[::1]/mcp",
        "https://example.invalid",
        "https://example.invalid/api/mcp",
    ] {
        server.url = Some(url.into());
        server.validate().unwrap();
    }
    for url in [
        "https://user@server/mcp",
        "https://user:password@server/mcp",
        "https://example.invalid/mcp?key=redacted",
        "https://example.invalid/mcp#secret",
        "https://example.invalid/mcp/key",
        "http://example.invalid/mcp",
        "http://127.1/mcp",
        "http://127.0.0.1/../mcp",
        "http://127.0.0.1/%6dcp",
        "file:///tmp/mcp",
        "https://example.invalid\\mcp",
        "https://example.invalid/secret/mcp",
        "https://example.invalid/mcp\n",
    ] {
        server.url = Some(url.into());
        assert!(server.validate().is_err());
    }
    for cmd in [
        "sh",
        "npx",
        "mcp-",
        "mcp-foo --flag",
        "mcp-x/y",
        "mcp-x;echo",
        "/tmp/mcp-example",
        "../x",
    ] {
        assert!(!catalog::valid_command(cmd));
    }
    for value in ["secret", "PATH", "MCP_A=x", "MCP_TOKEN\n", "MCP_"] {
        let mut server = http("docs");
        server.bearer_token_env_var = Some(value.into());
        assert!(server.validate().is_err());
    }
    let mut invalid = json!(http("docs"));
    invalid["headers"] = json!({"Authorization":"synthetic-private-value"});
    let e = run_at(tmp.path(), &call("save", Phase::Preview, invalid)).unwrap_err();
    assert!(!e.to_string().contains("synthetic-private-value"));
    assert!(!tmp.path().join("catalog.json").exists());
}

#[test]
fn codex_span_is_exact_and_never_claims_an_identical_foreign_section() {
    let target = Target::Codex;
    let entry = installed("docs");
    let sample = Document::parse(target, "")
        .unwrap()
        .patch("docs", None, Some(&entry))
        .unwrap();
    let foreign = Document::parse(target, &sample).unwrap();
    assert_eq!(foreign.status("docs", None), "unmanaged");
    assert!(foreign.patch("docs", None, Some(&entry)).is_err());
    // A byte-identical stanza inside a multi-line literal is unrelated.
    let raw =
        format!("title = '''{sample}'''\n# 注释\r\n[mcp_servers.other]\r\ncommand = '保留' # end");
    let doc = Document::parse(target, &raw).unwrap();
    let text = doc.patch("docs", None, Some(&entry)).unwrap();
    assert!(text.starts_with(&raw));
    let doc = Document::parse(target, &text).unwrap();
    let removed = doc.patch("docs", Some(&entry), None).unwrap();
    assert_eq!(removed, raw);
    for edited in [
        text.replace("enabled = true", "enabled = true # user comment"),
        format!("{text}\n[mcp_servers.docs.env]\nKEY='do not overwrite'\n"),
        text.replace("url = ", "# user\nurl = "),
    ] {
        let doc = Document::parse(target, &edited).unwrap();
        assert_eq!(doc.status("docs", Some(&entry)), "modified");
        assert!(doc.patch("docs", Some(&entry), None).is_err());
    }
    for malformed in [
        "mcp_servers = 1",
        "mcp_servers = {}",
        "mcp_servers.docs.command = 'x'",
        "[mcp.servers.docs]\ncommand='x'",
        "[mcp_servers.docs]\nx=2\nx=3",
        "[mcp_servers]\ndocs = 7",
        "mcpServers = {}",
    ] {
        assert!(Document::parse(target, malformed).is_err(), "{malformed}");
    }
}

#[test]
fn codex_stdio_forwards_names_only() {
    let mut server = http("notes");
    server.transport = Transport::Stdio;
    server.url = None;
    server.command = Some("mcp-notes".into());
    server.env_vars = vec!["MCP_NOTES_TOKEN".into()];
    server.validate().unwrap();
    let entry = Install {
        server: server.clone(),
        enabled: true,
        program: Some(Program {
            path: "/opt/example tools/mcp-notes".into(),
            sha256: "a".repeat(64),
        }),
    };
    let text = Document::parse(Target::Codex, "")
        .unwrap()
        .patch("notes", None, Some(&entry))
        .unwrap();
    assert!(text.contains("env_vars = [\"MCP_NOTES_TOKEN\"]"));
    assert!(text.contains("command = \"/opt/example tools/mcp-notes\""));
    assert!(!text.contains("type =") && !text.contains("args ="));
    assert!(!server.supported(Target::Agy));
    server.env_vars.push(server.env_vars[0].clone());
    assert!(server.validate().is_err());
}

#[test]
fn agy_keeps_foreign_literals_and_rejects_ambiguous_native_shapes() {
    let target = Target::Agy;
    let install = installed("docs");
    let raw = r#"{"extra":1.1234567890123456789012, "mcpServers": { "z": {"args":["a,b"]} }}"#;
    let updated = Document::parse(target, raw)
        .unwrap()
        .patch("docs", None, Some(&install))
        .unwrap();
    assert!(updated.contains("1.1234567890123456789012"));
    let doc = Document::parse(target, &updated).unwrap();
    assert_eq!(doc.patch("docs", Some(&install), None).unwrap(), raw);
    for raw in [
        "",
        " \t\r\n",
        "{}",
        "{\"extra\":1}\n",
        "{\n\"mcpServers\":{}\n}",
    ] {
        let updated = Document::parse(target, raw)
            .unwrap()
            .patch("docs", None, Some(&install))
            .unwrap();
        let data: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(
            data["mcpServers"]["docs"],
            json!({"disabled":false,"url":"https://example.invalid/mcp"})
        );
        let two = Document::parse(target, &updated)
            .unwrap()
            .patch("other", None, Some(&installed("other")))
            .unwrap();
        let one = Document::parse(target, &two)
            .unwrap()
            .patch("docs", Some(&install), None)
            .unwrap();
        assert_eq!(
            Document::parse(target, &one)
                .unwrap()
                .status("other", Some(&installed("other"))),
            "matched"
        );
    }
    for invalid in [
        "null",
        "[]",
        "{",
        "// comment\n{}",
        r#"{"mcp_servers":{}}"#,
        r#"{"mcpServers":[]}"#,
        r#"{"mcpServers":{"x":null}}"#,
        r#"{"mcpServers":{},"mcp\u0053ervers":{}}"#,
        r#"{"mcpServers":{"docs":{},"\u0064ocs":{}}}"#,
        r#"{"mcpServers":{"docs":{"url":"x","url":"y"}}}"#,
    ] {
        assert!(Document::parse(target, invalid).is_err(), "{invalid}");
    }
}

#[test]
fn guarded_files_and_approval_window() {
    let tmp = fixture();
    let root = tmp.path();
    let path = root.join("config.toml");
    let location = Location::at(root.to_path_buf(), Target::Codex).unwrap();
    let before = location.read().unwrap();
    assert!(before.text.is_none());
    fs::write(&path, "external").unwrap();
    permissions(&path, 0o600);
    assert!(before.replace("edited").is_err());
    let original = location.read().unwrap();
    fs::write(&path, "foreign").unwrap();
    assert!(original.replace("edited").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");
    permissions(&path, 0o664);
    assert!(location.read().is_err());
    permissions(&path, 0o400);
    assert!(location.read().is_err());
    permissions(&path, 0o600);
    fs::hard_link(&path, root.join("link")).unwrap();
    assert!(location.read().is_err());
    fs::remove_file(&path).unwrap();
    symlink(root.join("link"), &path).unwrap();
    assert!(location.read().is_err());
    fs::remove_file(&path).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
    assert!(location.read().is_err());
    let nested = root.join("symlink");
    symlink(root, &nested).unwrap();
    assert!(Location::at(nested, Target::Agy).unwrap().read().is_err());
    assert!(Location::at(root.join("../outside"), Target::Codex).is_err());
    assert!(Location::at("relative".into(), Target::Codex).is_err());
}

#[test]
fn executable_evidence_never_runs_the_candidate_or_follows_links() {
    let tmp = fixture();
    let root = tmp.path();
    let bin = root.join("mcp-docs");
    let lookup = || find_program("mcp-docs", std::iter::once(root.to_path_buf()));
    assert!(lookup().is_err());
    fs::write(&bin, "not an executable format").unwrap();
    permissions(&bin, 0o600);
    assert!(lookup().is_err());
    permissions(&bin, 0o700);
    let original = lookup().unwrap();
    fs::write(&bin, "second synthetic file").unwrap();
    assert_ne!(lookup().unwrap(), original);
    permissions(&bin, 0o775);
    assert!(lookup().is_err());
    permissions(&bin, 0o700);
    fs::rename(&bin, root.join("actual")).unwrap();
    symlink(root.join("actual"), bin).unwrap();
    assert!(lookup().is_err());
}

#[test]
fn project_callbacks_require_a_bound_plan_and_independently_undo() {
    let tmp = fixture();
    let root = tmp.path();
    let mut a = save(root, "a");
    let mut b = save(root, "b");
    let plan = |req: &Value| run_at(root, &call("plan", Phase::Query, req.clone())).unwrap();
    let sync = |req: &Value| run_at(root, &call("sync", Phase::Apply, req.clone()));
    assert!(sync(&a).is_err());
    let first = plan(&a);
    let second = plan(&b);
    a["expect"] = first["expect"].clone();
    b["expect"] = second["expect"].clone();
    assert!(sync(&a).unwrap()["verified"] == true);
    assert!(sync(&a).is_err());
    assert!(sync(&b).unwrap()["verified"] == true);
    let undo = call(
        "rollback",
        Phase::Apply,
        json!({"id":"a","receipt":first["receipt"]}),
    );
    assert!(run_at(root, &undo).unwrap()["verified"] == true);
    assert!(run_at(root, &undo).is_err());
    assert!(sync(&a).is_err());
    let list = run_at(root, &call("list", Phase::Query, json!({}))).unwrap();
    assert_eq!(list["servers"][0]["status"], "absent");
    assert_eq!(list["servers"][1]["status"], "matched");
    assert_eq!(list["servers"][1]["receipt"], second["receipt"]);
    let mut changed = json!({"id":"b","revision":b["revision"],"action":"disable"});
    changed["expect"] = plan(&changed)["expect"].clone();
    let path = root.join("client/config.toml");
    let original = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{original}# manual edit\n")).unwrap();
    assert!(sync(&changed).is_err());
    let mut old = json!(http("a"));
    old["url"] = json!("https://new.invalid/mcp");
    let mut edit = call("save", Phase::Preview, old);
    edit.preview = Some(run_at(root, &edit).unwrap());
    edit.phase = Phase::Apply;
    run_at(root, &edit).unwrap();
    assert!(run_at(root, &edit).is_err());
    assert_eq!(
        plan(&json!({"id":"a","revision":1,"action":"enable"}))["reason"],
        "stale_revision"
    );
}

#[test]
fn detach_after_manual_edits_is_local_only_and_leaves_the_external_file_intact() {
    let tmp = fixture();
    let root = tmp.path();
    let mut req = save(root, "docs");
    let plan = run_at(root, &call("plan", Phase::Query, req.clone())).unwrap();
    req["expect"] = plan["expect"].clone();
    run_at(root, &call("sync", Phase::Apply, req)).unwrap();
    let path = root.join("client/config.toml");
    let edited = "# manual edits\n[mcp_servers.docs]\ncommand='user-program'\n";
    fs::write(&path, edited).unwrap();
    let detach = json!({"id":"docs","revision":1,"action":"detach"});
    let preview = run_at(root, &call("plan", Phase::Query, detach.clone())).unwrap();
    assert_eq!(preview["status"], "modified");
    assert_eq!(preview["native_unchanged"], true);
    let mut release = call("sync", Phase::Apply, detach);
    release.input["expect"] = preview["expect"].clone();
    assert!(run_at(root, &release).is_err());
    release.preview = Some(preview);
    let result = run_at(root, &release).unwrap();
    assert!(result["verified"] == true && result["receipt"].is_null());
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    let status = run_at(root, &call("status", Phase::Query, json!({"id":"docs"}))).unwrap();
    assert_eq!(status["status"], "unmanaged");
    assert_eq!(status["managed"], false);
    let old = call(
        "rollback",
        Phase::Apply,
        json!({"id":"docs","receipt":plan["receipt"]}),
    );
    assert!(run_at(root, &old).is_err());
}

#[test]
fn interrupted_publish_reconciles_only_explainable_native_contents() {
    let tmp = fixture();
    let root = tmp.path();
    let mut input = save(root, "docs");
    let plan = run_at(root, &call("plan", Phase::Query, input.clone())).unwrap();
    input["expect"] = plan["expect"].clone();
    run_at(root, &call("sync", Phase::Apply, input)).unwrap();
    let path = root.join("client/config.toml");
    let active = fs::read_to_string(&path).unwrap();
    // Simulate termination after rename but before final catalog publication.
    {
        let mut db = Database::open(root, true).unwrap();
        let mut tracker = db.tracker(Target::Codex);
        tracker.pending = Some(Pending {
            id: "docs".into(),
            next: tracker.slots.remove("docs").unwrap(),
            before: digest(None::<String>),
            after: digest(Some(&active)),
            baseline: tracker.baseline.clone(),
        });
        db.persist(Target::Codex, tracker).unwrap();
    }
    let catalog = fs::read(root.join("catalog.json")).unwrap();
    let status = || run_at(root, &call("status", Phase::Query, json!({"id":"docs"}))).unwrap();
    assert_eq!(status()["receipt"], plan["receipt"]);
    assert_eq!(status()["status"], "matched");
    fs::write(&path, "# unexplained\n").unwrap();
    assert_eq!(status()["status"], "pending_sync");
    fs::remove_file(&path).unwrap();
    assert_eq!(status()["status"], "absent");
    assert_eq!(fs::read(root.join("catalog.json")).unwrap(), catalog);
}

#[test]
fn independent_catalog_readers_share_the_directory_lock() {
    let tmp = fixture();
    let root = tmp.path();
    let readers = [
        Database::open(root, false).unwrap(),
        Database::open(root, false).unwrap(),
    ];
    assert!(Database::open(root, true).is_err());
    drop(readers);
    let writer = Database::open(root, true).unwrap();
    assert!(Database::open(root, false).is_err());
    assert!(Database::open(root, true).is_err());
    drop(writer);
    assert!(Database::open(root, false).is_ok());
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}
