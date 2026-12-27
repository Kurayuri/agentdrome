#![cfg(target_os = "linux")]

use agentdrome_agent_adapter::testing::Fixture;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn fixture(root: &Path) -> Fixture<'_> {
    Fixture {
        root,
        app: "agy",
        exe: env!("CARGO_BIN_EXE_agentdrome-antigravity"),
    }
}

#[test]
fn unsupported_login_is_passive_and_usage_requires_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    host.install_mock(r#"
printf '%s\n' "$*" >> "$HOME/calls"
case "$*" in
    "help usage") printf '%s\n' 'Usage: agy usage [flags]' '' 'Show account quota usage' '' 'Flags:' \
        '  --help           Show help' '  --json           Shorthand for --output-format json' >&2;;
    "help login") echo 'Error: unknown subcommand: login' >&2; exit 1;;
    "usage --json")
        echo 'diagnostic outside JSON' >&2
        echo '{"command":{"data":{"groups":[{"name":"Test","buckets":[{"id":"test","remaining_fraction":0.2}]}]}}}';;
    *) exit 7;;
esac
"#);
    assert_eq!(host.direct("account.status", "query")["status"], "unknown");
    assert_eq!(host.direct("account.login", "query")["command"], "agy");
    let preview = host.direct("quota.collect", "preview");
    assert_eq!(
        fs::read_to_string(tmp.path().join("calls")).unwrap(),
        "help login\n"
    );
    let frame = host.invoke(
        "quota.collect",
        "apply",
        json!({}),
        preview,
        |_, _| panic!(),
    );
    assert_eq!(frame["result"]["metrics"][0]["percent"], 80.0);
    assert_eq!(
        fs::read_to_string(tmp.path().join("calls")).unwrap(),
        "help login\nhelp usage\nusage --json\n"
    );
}

#[test]
fn quota_readiness_requires_an_explicit_flag_on_the_requested_subcommand() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    for (usage, expected) in [
        ("echo 'usage --json'", "ready"),
        ("echo '  -j, --json  Print JSON' >&2", "ready"),
        (
            "echo '  --json-schema  --json is not available'",
            "unsupported",
        ),
        (
            "echo 'usage --json'; echo 'Unknown subcommand: usage' >&2",
            "unsupported",
        ),
        ("echo 'Usage of agy:'; echo '  --json'", "unsupported"),
        (
            "echo 'Usage: agy other [flags]'; echo '  --json'",
            "unsupported",
        ),
        ("echo 'usage --json'; exit 1", "unsupported"),
    ] {
        host.install_mock(&format!(
            r#"
printf '%s\n' "$*" >> "$HOME/calls"
case "$*" in
    "help login") echo '  --status-name  Pick a label';;
    "help usage") {usage};;
    *) exit 7;;
esac
"#
        ));
        let status = host.invoke(
            "account.status",
            "query",
            json!({"quota":true}),
            Value::Null,
            |_, _| panic!(),
        );
        assert_eq!(status["result"]["status"], "unknown");
        assert_eq!(status["result"]["quota"]["status"], expected, "{usage}");
        let calls = tmp.path().join("calls");
        assert_eq!(
            fs::read_to_string(&calls).unwrap(),
            "help login\nhelp usage\n"
        );
        fs::remove_file(calls).unwrap();
    }
}

#[test]
fn native_account_checks_use_only_the_selected_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    let id = "abcdefff-abcd-4175-9bfb-fe84450fd314";
    let callback = |name: &str, input: &Value| {
        assert_eq!(name, "account.get");
        assert_eq!(input["id"], id);
        json!({"id":id,"app":"agy","kind":"native","custody":"local"})
    };
    let invoke = |name| {
        host.invoke(
            name,
            "query",
            json!({"account_id":id}),
            Value::Null,
            callback,
        )
    };
    let selected = invoke("runtime.launch");
    let home = Path::new(selected["result"]["home"].as_str().unwrap());
    assert!(home.starts_with(tmp.path()));
    assert_eq!(invoke("account.status")["result"]["status"], "unavailable");
    assert!(!home.exists());
    fs::create_dir(home).unwrap();
    host.install_mock(
        r#"
case "$*" in
    "help login") echo 'login --status';;
    "login --status")
        [ "$XDG_DATA_HOME" = "$HOME/.local/share" ] || exit 7
        [ -e "$HOME/authorized" ] || exit 1
        ;;
    *) exit 7;;
esac
"#,
    );
    assert_eq!(invoke("account.status")["result"]["status"], "signed_out");
    fs::write(home.join("authorized"), "").unwrap();
    let status = invoke("account.status");
    assert_eq!(status["result"]["status"], "authenticated");
    assert_eq!(
        status["result"]["warnings"][0],
        "system_keyring_may_be_shared"
    );
    assert!(!tmp.path().join(".gemini").exists());
}

#[test]
fn gemini_uses_managed_settings_and_rechecks_provider_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let host = fixture(tmp.path());
    let callback = |cap: &str, input: &Value| {
        assert_eq!(cap, "provider.get");
        assert_eq!(input["id"], "p");
        json!({"id":"p","name":"sample","account_id":"key-id","app":"agy","revision":1,
            "protocol":"gemini","base_url":"https://example.invalid","model":"Model"})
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
    assert_eq!(host.direct("runtime.launch", "query")["mode"], "default");
    let result = host.invoke(
        "provider.activate",
        "apply",
        input,
        preview["result"].clone(),
        callback,
    );
    assert_eq!(result["result"]["status"], "verified");
    let frame = host.invoke("runtime.launch", "query", json!({}), Value::Null, callback);
    let active = &frame["result"];
    assert_eq!(active["mode"], "provider");
    assert_eq!(active["revision"], 1);
    let settings =
        Path::new(active["home"].as_str().unwrap()).join(".gemini/antigravity-cli/settings.json");
    assert!(settings.is_file());
    assert!(!tmp.path().join(".gemini").exists());
    let stale = host.invoke(
        "runtime.launch",
        "query",
        json!({}),
        Value::Null,
        |cap, input| {
            let mut provider = callback(cap, input);
            provider["revision"] = json!(2);
            provider
        },
    );
    assert!(stale["error"].is_object());
}
