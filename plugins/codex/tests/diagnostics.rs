#![cfg(target_os = "linux")]

use agentdrome_agent_adapter::testing::Fixture;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::net::UnixListener,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tungstenite::Message;

fn host(root: &Path) -> Fixture<'_> {
    Fixture {
        root,
        exe: env!("CARGO_BIN_EXE_agentdrome-codex"),
        app: "codex",
    }
}

#[test]
fn query_only_initializes_an_existing_local_socket_and_lists_features() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let fixture = host(home);
    fixture.install_mock(r#"
printf '%s\n' "$*" >> "$HOME/commands"
case "$*" in
  "features list")
     printf '%s\n' 'api_key_model_discovery stable false' 'code_mode_host beta true' \
       'auth_elicitation beta true' 'mcp_oauth_refresh_coordination under development false' \
       'credential-private stable true';;
  "app-server daemon version")
     printf '{"status":"running","socketPath":"%s/local.sock","appServerVersion":"private-version"}\n' "$HOME";;
  *) exit 17;;
esac
"#);
    let listener = UnixListener::bind(home.join("local.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let start = Instant::now();
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("missing local handshake: {e}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut websocket = tungstenite::accept(stream).unwrap();
        for (expected, result) in [
            ("initialize", json!({})),
            ("initialized", Value::Null),
            (
                "experimentalFeature/list",
                json!({"data":[
                {"name":"api_key_model_discovery","enabled":false},{"name":"code_mode_host","enabled":false}
            ],"nextCursor":"private-next"}),
            ),
            (
                "experimentalFeature/list",
                json!({"data":[
                    {"name":"auth_elicitation","enabled":true},{"name":"mcp_oauth_refresh_coordination","enabled":false},
                    {"name":"private-feature","enabled":true}
                ]}),
            ),
        ] {
            let request: Value =
                serde_json::from_str(websocket.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(request["method"], expected);
            if expected == "initialized" {
                continue;
            }
            if expected == "experimentalFeature/list" {
                let cursor = if result["nextCursor"].is_null() {
                    json!("private-next")
                } else {
                    Value::Null
                };
                assert_eq!(request["params"], json!({"limit":100,"cursor":cursor}));
            }
            let reply = json!({"id":request["id"],"result":result});
            websocket
                .send(Message::Text(reply.to_string().into()))
                .unwrap();
        }
    });
    let report = fixture.direct("runtime.diagnostics", "query");
    server.join().unwrap();
    assert_eq!(report["status"], "drift");
    assert_eq!(report["differences"], 1);
    assert_eq!(report["missing"], 0);
    assert_eq!(report["features"][2]["name"], "code_mode_host");
    assert_eq!(report["features"][2]["config"], true);
    assert_eq!(report["features"][2]["daemon"], false);
    assert!(!report.to_string().contains("private"));
    assert!(!report.to_string().contains(home.to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(home.join("commands")).unwrap(),
        "features list\napp-server daemon version\n"
    );
    assert!(!home.join(".codex").exists());
}

#[test]
fn stopped_daemon_is_not_started_and_the_query_never_accepts_a_profile() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = host(dir.path());
    fixture.install_mock(
        r#"
printf '%s\n' "$*" >> "$HOME/commands"
case "$*" in
  "features list") echo 'auth_elicitation beta false';;
  "app-server daemon version") echo '{"status":"notRunning"}';;
  *) exit 17;;
esac
"#,
    );
    let report = fixture.direct("runtime.diagnostics", "query");
    assert_eq!(report["status"], "unknown");
    assert_eq!(report["features"][1]["config"], false);
    assert_eq!(report["features"][1]["daemon"], Value::Null);
    assert_eq!(report["warnings"], json!(["daemon_unavailable"]));
    let rejected = fixture.invoke(
        "runtime.diagnostics",
        "query",
        json!({"account_id":"private"}),
        Value::Null,
        |_, _| panic!("unexpected account lookup"),
    );
    assert!(rejected.get("error").is_some());
    assert_eq!(
        fs::read_to_string(dir.path().join("commands")).unwrap(),
        "features list\napp-server daemon version\n"
    );
}
