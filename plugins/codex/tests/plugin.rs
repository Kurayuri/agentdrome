#![cfg(target_os = "linux")]

use agentdrome_agent_adapter::testing::Fixture;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn fixture(root: &Path) -> Fixture<'_> {
    Fixture {
        root,
        app: "codex",
        exe: env!("CARGO_BIN_EXE_agentdrome-codex"),
    }
}

#[test]
fn read_and_preview_only_probe_the_mock_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    assert_eq!(
        host.direct("runtime.status", "query")["status"],
        "unavailable"
    );
    host.install_mock(
        r#"
printf '%s\n' "$*" >> "$HOME/calls"
[ "$*" = "app-server daemon version" ] || exit 6
printf '%s\n' '{"status":"stopped"}'
"#,
    );
    assert_eq!(host.direct("runtime.status", "query")["status"], "stopped");
    assert_eq!(
        host.direct("runtime.start", "preview")["action"],
        "runtime.start"
    );
    assert_eq!(host.direct("account.status", "query")["status"], "unknown");
    assert_eq!(
        host.direct("account.login", "query")["command"],
        "codex login"
    );
    assert_eq!(host.direct("quota.collect", "preview")["inference"], false);
    let calls = fs::read_to_string(tmp.path().join("calls")).unwrap();
    assert_eq!(calls, "app-server daemon version\n".repeat(3));
}

#[test]
fn native_account_is_bound_by_id_through_sdk_without_touching_user_config() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    let id = "abcdefff-abcd-4175-9bfb-fe84450fd314";
    let callback = |cap: &str, input: &Value| match cap {
        "provider.get" => json!({"id":"p","name":"demo","app":"codex","revision":1,
            "protocol":"native","account_id":id,"base_url":"","model":"mock-model"}),
        "account.get" => {
            assert_eq!(input["id"], id);
            json!({"id":id,"app":"codex","kind":"native","custody":"local"})
        }
        _ => panic!("unexpected dependency {cap}"),
    };
    let input = json!({"provider_id":"p"});
    let preview = host.invoke(
        "provider.activate",
        "preview",
        input.clone(),
        Value::Null,
        callback,
    );
    assert_eq!(preview["result"]["scope"], "managed_cli");
    assert!(!tmp.path().join("active.json").exists());
    let applied = host.invoke(
        "provider.activate",
        "apply",
        input,
        preview["result"].clone(),
        callback,
    );
    assert_eq!(applied["result"]["status"], "verified");
    let active = host.invoke("runtime.launch", "query", json!({}), Value::Null, callback);
    let selected = host.invoke(
        "runtime.launch",
        "query",
        json!({"account_id":id}),
        Value::Null,
        callback,
    );
    assert_eq!(active["result"]["mode"], "account");
    assert_eq!(active["result"]["home"], selected["result"]["home"]);
    assert_eq!(active["result"]["model"], "mock-model");
    assert!(!tmp.path().join(".codex").exists());
    let status = || {
        host.invoke(
            "account.status",
            "query",
            json!({"account_id":id}),
            Value::Null,
            callback,
        )
    };
    assert_eq!(status()["result"]["status"], "unavailable");
    let home = Path::new(active["result"]["home"].as_str().unwrap());
    assert!(home.starts_with(tmp.path()));
    fs::create_dir(home).unwrap();
    host.install_mock(
        r#"
[ "$*" = 'login status' ] && [ -d "$CODEX_HOME" ] && [ "$CODEX_HOME" != "$HOME/.codex" ]
"#,
    );
    assert_eq!(status()["result"]["status"], "authenticated");
    let invalid = host.invoke(
        "runtime.launch",
        "query",
        json!({"account_id":id}),
        Value::Null,
        |_, _| json!({"id":id,"kind":"native","app":"agy","custody":"local"}),
    );
    assert!(invalid["error"].is_object());
}

#[test]
fn deactivation_rechecks_the_local_selection_without_catalog_access() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    let active = tmp.path().join("active.json");
    let select = |id: &str, revision: u64| {
        let value = json!({"provider_id":id,"revision":revision});
        fs::write(&active, value.to_string()).unwrap();
    };
    let apply = |plan: Value| {
        host.invoke("provider.deactivate", "apply", json!({}), plan, |_, _| {
            panic!("clearing a stale selection must not need the provider")
        })
    };
    let empty = host.direct("provider.deactivate", "preview");
    select("revoked", 3);
    assert!(apply(empty)["error"].is_object());
    let plan = host.direct("provider.deactivate", "preview");
    assert_eq!(plan["provider_id"], "revoked");
    assert_eq!(plan["revision"], 3);
    for (id, revision) in [("revoked", 4), ("replacement", 3)] {
        select(id, revision);
        let before = fs::read(&active).unwrap();
        assert!(apply(plan.clone())["error"].is_object());
        assert_eq!(fs::read(&active).unwrap(), before);
    }
    let current = host.direct("provider.deactivate", "preview");
    assert_eq!(apply(current)["result"]["changed"], true);
    assert!(!active.exists());
    assert!(apply(plan)["error"].is_object());
    assert_eq!(host.direct("runtime.launch", "query")["mode"], "default");
}
