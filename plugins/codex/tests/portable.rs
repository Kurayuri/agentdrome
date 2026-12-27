//! Cross-platform fixture. Run using cargo test --test portable.
#[cfg(target_os = "linux")]
#[path = "../src/portable.rs"]
mod portable;
#[cfg(target_os = "linux")]
#[path = "../src/quota_fields.rs"]
mod quota_fields;

use agentdrome_agent_adapter::testing::portable::{self as test, Fixture};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn mock(args: &str, mode: &str) -> i32 {
    match args {
        "--help" => println!("Commands:\n  login  Sign in\n  app-server  Run the server"),
        "login --help" => println!("Commands:\n  status    Check login"),
        "login status" => {
            println!("private-fixture-id@example.test");
            return i32::from(mode == "error");
        }
        "app-server --help" if mode == "old" => println!("Options:\n  --other"),
        "app-server --help" => println!("Options:\n  --listen <URL>"),
        "app-server --listen stdio://" => server(mode),
        _ => panic!("unexpected CLI action"),
    }
    0
}

fn server(mode: &str) {
    let mut lines = io::stdin().lock().lines();
    let mut next = || -> Value { serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap() };
    let init = next();
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["clientInfo"]["name"], "agentdrome");
    println!(
        "{}",
        json!({"id":1,"result":{"userAgent":"private-fixture-server"}})
    );
    io::stdout().flush().unwrap();
    assert_eq!(next(), json!({"method":"initialized","params":{}}));
    let account =
        |id: u32| json!({"id":id,"method":"account/read","params":{"refreshToken":false}});
    assert_eq!(next(), account(2));
    let mut first = json!({"account":{"type":"chatgpt","planType":"plus","email":"private-fixture-id@example.test"},
        "workspaceRouting":{"chatgptAccountId":"private-fixture-workspace"}});
    if mode == "api" {
        first["account"]["type"] = json!("apiKey");
    }
    if mode == "no_workspace" {
        first["workspaceRouting"] = Value::Null;
    }
    println!(
        "{}",
        json!({"method":"account/updated","params":{"name":"private-fixture-user"}})
    );
    println!("{}", json!({"id":2,"result":first}));
    io::stdout().flush().unwrap();
    if mode == "api" {
        assert!(lines.next().is_none());
        return;
    }
    assert_eq!(next(), json!({"id":3,"method":"account/rateLimits/read"}));
    let used = if mode == "bad" { 101.0 } else { 37.5 };
    let mut response = json!({"id":3,"result":{"rateLimits":{
        "limitId":"codex","primary":{"usedPercent":used,"windowDurationMins":300},
        "secondary":{"usedPercent":22.0,"resetsAt":1893456000}}}});
    if mode == "wrong_id" {
        response["id"] = json!(6);
    }
    if mode == "error" {
        response["error"] = json!({"message":"private-fixture-failed"});
    }
    println!("{response}");
    io::stdout().flush().unwrap();
    if mode == "wrong_id" || mode == "error" {
        return;
    }
    assert_eq!(next(), account(4));
    if mode == "changed" {
        first["workspaceRouting"]["chatgptAccountId"] = json!("private-fixture-other");
    }
    println!("{}", json!({"id":4,"result":first}));
}

fn main() {
    #[cfg(target_os = "linux")]
    if test::adapter() {
        return portable::run().unwrap();
    }
    test::fake_cli("codex", mock);
    let root = tempfile::tempdir().unwrap();
    let f = Fixture::new(root.path(), "codex", env!("CARGO_BIN_EXE_agentdrome-codex"));
    f.check_common("AGENTDROME_CODEX_QUOTA");
    f.mode("error");
    let runtime = f.query("runtime.status");
    assert_eq!(runtime["configured"], true);
    assert_eq!(runtime["status"], "unknown");
    assert_eq!(f.trace(), "");
    assert_eq!(f.query("account.verify")["status"], "unverified");
    assert_eq!(f.trace(), "--help\nlogin --help\nlogin status\n");
    f.mode("old");
    assert_eq!(f.collect()["status"], "unsupported");
    assert_eq!(f.trace(), "--help\napp-server --help\n");

    for (mode, status) in [
        ("api", "unsupported"),
        ("wrong_id", "unavailable"),
        ("error", "unavailable"),
        ("bad", "invalid_response"),
        ("changed", "binding_changed"),
    ] {
        f.mode(mode);
        let quota = f.collect();
        assert_eq!(quota["status"], status, "{mode}: {quota}");
        assert_eq!(quota["metrics"], json!([]));
    }
    f.mode("no_workspace");
    let anonymous = f.collect();
    assert_eq!(anonymous["status"], "ok");
    assert!(anonymous.get("target_v2").is_none_or(Value::is_null));

    f.mode("");
    let quota = f.collect();
    assert_eq!(quota["status"], "ok");
    assert_eq!(quota["metrics"][0]["percent"], 37.5);
    assert_eq!(quota["metrics"][1]["reset_at"], 1893456000);
    assert!(quota["target_v2"].is_object());
    assert_eq!(
        f.trace(),
        "--help\napp-server --help\napp-server --listen stdio://\n"
    );
    println!("Codex native CLI contract passed");
}
