use super::{
    confirm,
    files::Root,
    model::{Thread, hash},
    rollout,
    socket::{CONTROL, diagnose},
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::{fs, os::unix::net::UnixListener, time::Duration};
use tungstenite::Message;

const ID: &str = "019ab131-1819-71e0-8271-13d2e889b701";
const PARENT: &str = "019ab131-1819-71e0-8271-13d2e889b702";

fn thread() -> Thread {
    Thread {
        id: ID.to_owned(),
        rollout_path: format!("sessions/2026/07/19/rollout-2026-07-19T00-00-01-{ID}.jsonl"),
        created_at: 1,
        updated_at: 2,
        model_provider: "old".to_owned(),
        cwd: "/src".to_owned(),
        archived: false,
        title: String::new(),
        index_updated_at: "2026-07-19T00:00:00Z".to_owned(),
        parent_id: None,
        edge_status: None,
        bytes: 1,
        sha256: hash([0]),
    }
}

#[test]
fn preserves_historical_segments_and_raw_json() -> Result<()> {
    let t = thread();
    let prior = format!(
        r#"{{"type":"session_meta","payload":{{"id":"{PARENT}","cwd":"/src","model_provider":"old"}}}}"#
    );
    let own = format!(
        r#"{{ "type":"session_meta","payload":{{"id":"{ID}","forked_from_id":"{PARENT}", "model_provider":"old", "note":"old", "cwd":"\/src", "other":18446744073709551617}} }}"#
    );
    let user = r#"{"type":"response_item","payload":{"type":"message","text":"\/src","model_provider":"old"}}"#;
    let raw = format!("{prior}\r\n{own}\r\n{user}");
    let parsed = rollout::parse(&t, raw.as_bytes(), "/dest", "new")?;
    assert_eq!(parsed.parent.as_deref(), Some(PARENT));
    assert!(parsed.history.contains(PARENT));
    let changed = own
        .replace(r#""model_provider":"old""#, r#""model_provider":"new""#)
        .replace(r#""cwd":"\/src""#, r#""cwd":"/dest""#);
    assert_eq!(
        parsed.rewritten.unwrap(),
        format!("{prior}\r\n{changed}\r\n{user}").as_bytes()
    );
    assert!(rollout::parse(&t, format!("{own}\n{prior}").as_bytes(), "/src", "old").is_err());
    Ok(())
}

#[test]
fn rejects_ambiguous_or_duplicate_meta_before_rewrite() {
    let t = thread();
    for extra in [
        format!(r#""session_id":"{PARENT}""#),
        r#""cwd":"/src""#.into(),
        r#""model_provider":"another""#.into(),
        r#""parent_thread_id":"bad""#.into(),
    ] {
        let row = format!(
            r#"{{"type":"session_meta","payload":{{"id":"{ID}","cwd":"/src","model_provider":"old",{extra}}}}}"#
        );
        assert!(rollout::parse(&t, row.as_bytes(), "/dest", "new").is_err());
    }
}

#[test]
fn refuses_stale_preview_identity_and_target_state() -> Result<()> {
    let receipt = json!({"backup_id":hash([1]),"changed":true});
    let call: Call = serde_json::from_value(
        json!({"node":"local","capability":"session_migration.backup",
        "app":"codex","instance":"default","input":{},"phase":"apply","preview":receipt}),
    )?;
    assert_eq!(confirm(&call, receipt.clone())?, receipt);
    assert!(confirm(&call, json!({"backup_id":hash([2]),"changed":true})).is_err());
    assert!(confirm(&call, json!({"backup_id":hash([1]),"changed":false})).is_err());
    Ok(())
}

#[test]
fn held_files_detect_unlinked_and_replaced_input() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let r = Root::open(tmp.path(), false)?;
    let log = tmp.path().join("log");
    fs::write(&log, "one")?;
    let read = r.hold("log", 3)?;
    let data = read.bytes()?;
    fs::write(&log, "new")?;
    assert!(read.compare(&r, &data).is_err());
    let read = r.hold("log", 3)?;
    fs::rename(&log, tmp.path().join("moved"))?;
    fs::write(&log, "new")?;
    assert!(read.check(&r).is_err());
    assert!(r.hold("log", 2).is_err());
    assert!(r.write("other", b"no").is_err());
    Ok(())
}

#[test]
fn a_failed_stage_is_removed_and_a_concurrent_destination_is_preserved() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir()?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    let r = Root::open(tmp.path(), true)?;
    let id = hash([1]);
    assert!(
        r.publish(&id, |stage| {
            stage.write("codex/part", b"synthetic")?;
            bail!("stop")
        })
        .is_err()
    );
    assert!(r.names(1)?.is_empty());
    assert!(
        r.publish(&id, |stage| {
            stage.write("codex/other", b"synthetic")?;
            r.child(&id, true)?.write("existing", b"ok")?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(r.names(1)?, std::slice::from_ref(&id));
    assert_eq!(r.child(&id, false)?.names(1)?, ["existing"]);
    Ok(())
}

#[test]
fn diagnostic_connects_only_to_a_pinned_local_socket_and_queries_loaded_ids() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::create_dir(tmp.path().join("app-server-control"))?;
    let r = Root::open(tmp.path(), false)?;
    let listener = UnixListener::bind(tmp.path().join(CONTROL))?;
    let server = std::thread::spawn(move || {
        let (client, _) = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut stream = tungstenite::accept(client).unwrap();
        for (n, expected) in [
            "initialize",
            "initialized",
            "thread/loaded/list",
            "thread/loaded/list",
        ]
        .iter()
        .enumerate()
        {
            let msg = stream.read().unwrap().into_text().unwrap();
            let value: Value = serde_json::from_str(&msg).unwrap();
            assert_eq!(value["method"], *expected);
            assert!(!msg.contains(ID));
            let result = match n {
                0 => json!({}),
                1 => {
                    assert!(value.get("id").is_none());
                    continue;
                }
                2 => {
                    assert_eq!(value["params"], json!({"limit":100}));
                    stream
                        .send(Message::Text(
                            json!({"method":"note","params":{"label":"private-note"}})
                                .to_string()
                                .into(),
                        ))
                        .unwrap();
                    json!({"data":[PARENT],"nextCursor":"page-2"})
                }
                _ => {
                    assert_eq!(value["params"], json!({"limit":100,"cursor":"page-2"}));
                    json!({"data":[ID],"nextCursor":null})
                }
            };
            stream
                .send(Message::Text(
                    json!({"id":value["id"],"result":result}).to_string().into(),
                ))
                .unwrap();
        }
        // No resume, turn, login, subscription or speculative follow-up.
        assert!(stream.read().is_err());
    });
    let result = diagnose(&r, ID)?;
    assert_eq!(
        result,
        json!({"session_id":ID,"status":"ok","loaded":true,"started":false,"turn_sent":false})
    );
    server.join().unwrap();
    Ok(())
}
