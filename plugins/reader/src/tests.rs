use super::{
    files::{self, Inventory, Native, Private, Source},
    model::{self, Bundle, Dialogue, Entry, Flags, Message, Speaker},
    rollout,
    store::{self, Change},
};
use agentdrome_plugin_sdk::{Call, Phase, Role};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::{TempDir, tempdir};

fn private() -> Result<TempDir> {
    let root = tempdir()?;
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

fn only(root: &Native) -> Result<Source> {
    let mut inventory = Inventory::default();
    root.list(&mut inventory)?;
    assert_eq!(inventory.sources.len(), 1);
    Ok(inventory.sources.remove(0))
}

fn read(root: &Path) -> Result<rollout::Parsed> {
    let native = Native::at(root.to_owned())?.context("no synthetic directory")?;
    let source = only(&native)?;
    native.read(&source, |file| rollout::load(file, &source, &mut 0))
}

const SIMPLE: &str = r#"{"type":"session_meta","payload":{"id":"parent"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"hello"}}
"#;

#[test]
fn compressed_continuation_uses_last_identity_and_visible_text() -> Result<()> {
    let root = private()?;
    let dir = root.path().join("archived_sessions");
    fs::create_dir(&dir)?;
    let continuation = r#"{"type":"session_meta","payload":{"id":"child","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}}}
{"type":"response_item","payload":{"type":"reasoning","summary":"excluded"}}
{"type":"response_item","payload":{"type":"message","channel":"analysis","role":"assistant","content":"excluded"}}
{"type":"response_item","payload":{"type":"message","role":"system","content":"excluded"}}
{"type":"response_item","timestamp":"2025-01-01T00:00:00Z","payload":{"type":"message","role":"assistant","content":["答复",{"type":"output_text","text":"\u001b说明\u202e"},{"type":"image","text":"excluded"}]}}
{"type":"event_msg","payload":{"type":"agent_message","message":"excluded"}}
"#;
    let raw = format!("\u{feff}{SIMPLE}{continuation}");
    fs::write(
        dir.join("rollout-child.jsonl.zst"),
        zstd::encode_all(raw.as_bytes(), 1)?,
    )?;
    let parsed = read(root.path())?;
    assert_eq!(parsed.session.session_id, "child");
    assert_eq!(parsed.session.parent_id.as_deref(), Some("parent"));
    assert_eq!(parsed.session.updated_at, 1_735_689_600);
    assert!(!parsed.partial);
    assert_eq!(parsed.session.messages.len(), 2);
    assert_eq!(parsed.session.messages[1].text, "答复\n说明");
    assert_eq!(parsed.session.find("说明").unwrap().0, Some(1));
    let bundle = Bundle::export(parsed.session)?;
    assert!(!serde_json::to_string(&bundle)?.contains("excluded"));
    bundle.validate()
}

#[test]
fn user_context_is_filtered_at_text_part_boundaries() -> Result<()> {
    let root = private()?;
    let dir = root.path().join("sessions");
    fs::create_dir(&dir)?;
    let card = "<environment_context>private</environment_context>";
    let quote = "请解释 <environment_context>引用</environment_context>";
    let rows = [
        json!(["第一段", {"type":"input_text","text":card}, "第二段"]),
        json!([card, "提问", card]),
        json!(format!(" {card}\r\n{card}\n  续问")),
        json!(["<environment_context>private", quote]),
        json!("  <environment_context_extra>普通文字"),
    ];
    let mut input = String::from(SIMPLE);
    for row in rows {
        input.push_str(
            &json!({"type":"response_item","payload":{
                "type":"message","role":"user","content":row
            }})
            .to_string(),
        );
        input.push('\n');
    }
    fs::write(dir.join("rollout-parts.jsonl"), input)?;
    let parsed = read(root.path())?;
    let texts: Vec<_> = parsed
        .session
        .messages
        .iter()
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "hello",
            "第一段\n第二段",
            "提问",
            "  续问",
            quote,
            "  <environment_context_extra>普通文字"
        ]
    );
    assert!(parsed.session.find("private").is_none());
    Ok(())
}

#[test]
fn malformed_oversized_and_partial_files_are_distinct() -> Result<()> {
    let root = private()?;
    let dir = root.path().join("sessions");
    fs::create_dir(&dir)?;
    let file = dir.join("rollout-small.jsonl");
    fs::write(&file, format!("{SIMPLE}{{\"type\":\""))?;
    assert!(read(root.path())?.partial);
    fs::write(&file, format!("{SIMPLE}{{\"type\":\"\n"))?;
    assert!(read(root.path()).is_err());
    fs::write(
        &file,
        format!("{SIMPLE}{}", " ".repeat(8 * 1024 * 1024 + 1)),
    )?;
    assert!(read(root.path()).is_err());
    fs::write(
        &file,
        r#"{"type":"session_meta","payload":{"id":"../wrong"}}
{"type":"event_msg","payload":{"type":"user_message","message":"test"}}"#,
    )?;
    assert!(read(root.path()).is_err());
    Ok(())
}

#[test]
fn native_read_rechecks_file_and_denies_aliases() -> Result<()> {
    let root = private()?;
    let logs = root.path().join("sessions");
    fs::create_dir(&logs)?;
    let file = logs.join("rollout-s.jsonl");
    fs::write(&file, SIMPLE)?;
    let alias = root.path().join("other");
    symlink(&logs, &alias)?;
    assert!(Native::at(alias).is_err());
    let native = Native::at(root.path().to_owned())?.unwrap();
    let source = only(&native)?;
    assert!(
        native
            .read(&source, |_| {
                fs::write(&file, "changed during read")?;
                Ok(())
            })
            .is_err()
    );
    for id in ["n-..", "i-/tmp", "i-💬", &format!("i-{}", "F".repeat(64))] {
        assert!(!files::valid_id(id));
    }
    Ok(())
}

fn action(phase: Phase, preview: Option<Value>) -> Call {
    Call {
        local_node: "test".into(),
        node: "test".into(),
        hub_id: None,
        role: Role::Standalone,
        capability: "sessions.archive".into(),
        app: "codex".into(),
        instance: "default".into(),
        phase,
        preview,
        input: json!({}),
    }
}

#[test]
fn changed_source_rejects_confirmation_and_writes_no_label() -> Result<()> {
    let root = private()?;
    let logs = root.path().join("sessions");
    fs::create_dir(&logs)?;
    let file = logs.join("rollout-a.jsonl");
    fs::write(&file, SIMPLE)?;
    let native = Native::at(root.path().to_owned())?.unwrap();
    let data = private()?;
    let library = Private::at(data.path(), true)?;
    assert!(Private::at(data.path(), false).is_err());
    let doc = || store::live(&library, &native, &only(&native)?, &mut 0);
    let preview = doc()?.change(
        &library,
        &action(Phase::Preview, None),
        Change::Archive(true),
    )?;
    assert!(!preview.to_string().contains("hello"));
    fs::write(&file, SIMPLE.replace("hello", "new message"))?;
    assert!(
        doc()?
            .change(
                &library,
                &action(Phase::Apply, Some(preview)),
                Change::Archive(true)
            )
            .is_err()
    );
    assert_eq!(fs::read_dir(data.path())?.count(), 0);
    Ok(())
}

fn dialogue(n: usize, size: usize) -> Dialogue {
    Dialogue {
        session_id: "sample".into(),
        parent_id: None,
        updated_at: 123,
        messages: (0..n)
            .map(|_| Message {
                role: Speaker::User,
                timestamp: Some(123),
                text: "x".repeat(size),
            })
            .collect(),
    }
}

#[test]
fn repeat_import_preserves_an_unreadable_private_copy() -> Result<()> {
    let data = private()?;
    let library = Private::at(data.path(), true)?;
    let input = || Bundle::export(dialogue(1, 24));
    let mut call = action(Phase::Preview, None);
    call.capability = "sessions.import".into();
    let plan = store::import(&library, &call, input()?)?;
    let path = data
        .path()
        .join(format!("{}.json", plan["id"].as_str().unwrap()));
    call.phase = Phase::Apply;
    call.preview = Some(json!({"changed":false}));
    assert!(store::import(&library, &call, input()?).is_err());
    assert!(!path.exists());
    call.preview = Some(plan.clone());
    assert_eq!(store::import(&library, &call, input()?)?, plan);
    fs::write(&path, "unreadable fixture")?;
    assert!(store::import(&library, &call, input()?).is_err());
    assert_eq!(fs::read_to_string(&path)?, "unreadable fixture");
    Ok(())
}

#[test]
fn export_is_bounded_and_large_reads_make_progress() -> Result<()> {
    let entry = Entry {
        session: dialogue(10, model::MAX_MESSAGE),
        flags: Flags::initial(false),
        id: "sample".into(),
        native_archived: false,
        partial: false,
        revision: "fixture".into(),
        bytes: 0,
    };
    entry.session.validate()?;
    let mut at = 0;
    loop {
        let page = entry.page(at, 50)?;
        let rows = page["messages"].as_array().unwrap();
        assert!(!rows.is_empty());
        assert_eq!(rows[0]["index"], at);
        assert!(serde_json::to_vec(rows)?.len() < 1024 * 1024);
        at += rows.len();
        if page["next_offset"].is_null() {
            break;
        }
        assert_eq!(page["next_offset"], at);
    }
    assert_eq!(at, 10);
    assert!(Bundle::export(entry.session).is_err());
    assert!(dialogue(1, model::MAX_MESSAGE + 1).validate().is_err());
    Ok(())
}

#[test]
fn search_maps_expanding_lowercase_back_to_the_original_excerpt() {
    let mut d = dialogue(1, 1);
    d.messages[0].text = format!("{}关键字 Answer", "İ".repeat(300));
    let (index, snippet) = d.find("answer").unwrap();
    assert_eq!(index, Some(0));
    assert!(snippet.ends_with("关键字 Answer"));
}

#[test]
fn import_rejects_extra_fields_wrong_roles_and_invalid_metadata() -> Result<()> {
    let original = serde_json::to_value(Bundle::export(dialogue(1, 4))?)?;
    for (pointer, value) in [
        ("/session/messages/0/role", json!("tool")),
        ("/session/messages/0/text", json!("\u{1b}")),
        ("/session/parent_id", json!("sample")),
        ("/session/updated_at", json!(-5)),
        ("/version", json!(2)),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        if let Ok(mut parsed) = serde_json::from_value::<Bundle>(changed) {
            // Envelope consistency alone must never admit malformed data.
            parsed.sha256 = model::digest(serde_json::to_vec(&parsed.session)?);
            assert!(parsed.validate().is_err(), "{pointer}");
        }
    }
    let mut stale = serde_json::from_value::<Bundle>(original.clone())?;
    stale.session.messages[0].text = "changed".into();
    assert!(stale.validate().is_err());
    let mut extra = original;
    extra["session"]["messages"][0]["tool"] = json!({"command":"never"});
    assert!(serde_json::from_value::<Bundle>(extra).is_err());
    Ok(())
}
