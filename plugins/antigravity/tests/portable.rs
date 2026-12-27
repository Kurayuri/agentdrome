//! Cross-platform fixture. Run using cargo test --test portable.
#[cfg(target_os = "linux")]
#[path = "../src/portable.rs"]
mod portable;
#[cfg(target_os = "linux")]
#[path = "../src/quota_fields.rs"]
mod quota_fields;

use agentdrome_agent_adapter::testing::portable::{self as test, Fixture};
use serde_json::json;
use std::time::{Duration, Instant};

fn mock(args: &str, mode: &str) -> i32 {
    match args {
        // This family prints all help to stderr and advertises usage but
        // neither login nor server. Unknown commands may be treated as prompts.
        "--help" if mode == "stderr" => eprintln!(
            "Usage of agy:\n  --json-schema  Schema\nAvailable subcommands:\n  acp  Agent\n  usage  Show account quota usage"
        ),
        "--help" if mode == "no_commands" => (),
        "--help" => {
            println!("Commands:\n  login  Sign in\n  server  Inspect\n  usage  Show limits")
        }
        "login --help" if mode == "no_status" => eprintln!("Options:\n  --status-json"),
        "login --help" => println!("Options:\n  --status    Check login"),
        "server --help" => println!("Commands:\n   status  Inspect\n   stop  Interrupt"),
        "usage --help" if mode == "stderr" => eprintln!(
            "Usage: agy usage [flags]\n\nFlags:\n  -h  Show help\n  --help  Show help\n  --json  Shorthand for --output-format json\n  --output-format  Output format"
        ),
        "usage --help" if mode == "schema" => eprintln!("Flags:\n  --json-schema  Schema"),
        "usage --help" if mode == "fallback" => eprintln!("Usage of agy:\n  --json"),
        "usage --help" if mode == "other" => eprintln!("Usage: agy other [flags]\n  --json"),
        "usage --help" if mode == "combined_limit" => {
            println!("Options:\n  --json\n{}", "x".repeat(512 * 1024));
            eprintln!("{}", "x".repeat(512 * 1024));
        }
        "usage --help" if mode == "failed_help" => {
            eprintln!("Flags:\n  --json");
            return 1;
        }
        "usage --help" if mode == "plain" => {
            println!("Options:\n  --output-format  No --json flag")
        }
        "usage --help" if mode == "unknown" => println!("Unknown subcommand\n  --json"),
        "usage --help" => println!("Options:\n  --json  Print usage as JSON"),
        "login --status" => {
            println!("private-fixture-id@example.test");
            return match mode {
                "signed_out" => 1,
                "error" => 2,
                _ => 0,
            };
        }
        "server status" => {
            let status = match mode {
                "stopped" => "inactive",
                "down" => "unreachable",
                _ => "running",
            };
            println!("Status:  {status}\nPID: 5678\nLog path: private-fixture-server");
        }
        "usage --json" => {
            let fraction = if mode == "bad" { 1.5 } else { 0.25 };
            println!(
                "{}",
                json!({"status":"SUCCESS","private":"private-fixture-id@example.test",
                "command":{"data":{"groups":[{"name":"Pro","buckets":[
                    {"id":"window","remaining_fraction":fraction,"reset_time":"2027-01-01T00:00:00Z"},
                    {"id":"count","remaining_count":3}
                ]}]}}})
            );
        }
        _ => panic!("unexpected CLI action"),
    }
    0
}

fn main() {
    #[cfg(target_os = "linux")]
    if test::adapter() {
        return portable::run().unwrap();
    }
    test::fake_cli("agy", mock);
    let root = tempfile::tempdir().unwrap();
    let f = Fixture::new(
        root.path(),
        "agy",
        env!("CARGO_BIN_EXE_agentdrome-antigravity"),
    );
    f.check_common("AGENTDROME_AGY_QUOTA");

    let state = f.query("account.verify");
    assert_eq!(state["warnings"], json!(["system_keyring_may_be_shared"]));
    for (mode, status) in [("signed_out", "signed_out"), ("error", "unverified")] {
        f.mode(mode);
        assert_eq!(f.query("account.verify")["status"], status);
        assert_eq!(f.trace(), "--help\nlogin --help\nlogin --status\n");
    }
    for (mode, status) in [
        ("", "running"),
        ("stopped", "stopped"),
        ("down", "unhealthy"),
    ] {
        f.mode(mode);
        assert_eq!(f.query("runtime.status")["status"], status);
        assert_eq!(f.trace(), "--help\nserver --help\nserver status\n");
    }

    for mode in ["stderr", "no_commands"] {
        f.mode(mode);
        assert_eq!(f.query("account.status")["status"], "unknown");
        assert_eq!(f.trace(), "--help\n");
        f.mode(mode);
        assert_eq!(f.query("runtime.status")["status"], "unknown");
        assert_eq!(f.trace(), "--help\n");
    }
    f.mode("no_status");
    assert_eq!(f.query("account.status")["status"], "unknown");
    assert_eq!(f.trace(), "--help\nlogin --help\n");

    f.mode("stderr");
    let quota = f.collect();
    assert_eq!(quota["status"], "ok");
    assert_eq!(quota["metrics"][0]["percent"], 75.0);
    assert_eq!(f.trace(), "--help\nusage --help\nusage --json\n");

    for mode in [
        "plain",
        "unknown",
        "schema",
        "fallback",
        "other",
        "combined_limit",
        "failed_help",
    ] {
        f.mode(mode);
        assert_eq!(f.collect()["status"], "unsupported");
        assert_eq!(f.trace(), "--help\nusage --help\n");
    }
    f.mode("bad");
    assert_eq!(f.collect()["metrics"], json!([]));
    f.mode("");
    let quota = f.collect();
    assert_eq!(quota["status"], "ok");
    assert_eq!(quota["metrics"][0]["percent"], 75.0);
    assert_eq!(quota["metrics"][1]["remaining"], 3.0);
    assert!(quota.get("target_v2").is_none_or(|v| v.is_null()));
    assert_eq!(f.trace(), "--help\nusage --help\nusage --json\n");

    f.mode("slow");
    let started = Instant::now();
    assert_eq!(f.query("account.status")["status"], "unknown");
    assert!(started.elapsed() < Duration::from_secs(12));
    assert_eq!(f.trace(), "--help\n");
    assert!(!root.path().join("late").exists());
    println!("Antigravity native CLI contract passed");
}
