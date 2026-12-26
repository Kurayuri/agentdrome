//! Disposable test processes avoid changing rustc's test harness environment.
//! No fixture opens or runs the user's native installations.
use super::*;
use std::{
    env, fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const MODEL: &str = "gpt-6.3-demo";
const MOCK: &str = r#"#!/usr/bin/python3
import json,os,sys,time
from pathlib import Path
root=Path(os.environ['HOME'])
args=sys.argv[1:]
mode=(root/'mode').read_text()
run=Path.cwd()
state=dict(args=args, env=dict(os.environ), cwd=str(run), mode=oct(run.stat().st_mode & 0o777),
           stdin=sys.stdin.read(1), pid=os.getpid(), group=os.getpgrp())
if mode in ('stall','orphan'):
    nested=os.fork()
    if not nested:
        time.sleep(0.6)
        (root/'survived').touch()
        os._exit(0)
    state['nested']=nested
(root/'start').write_text(json.dumps(state))
(root/'start').rename(root/'observed')
print('fixture-private-stdout')
print('fixture-private-stderr', file=sys.stderr)
if mode=='stall': time.sleep(10)
if mode=='failed': sys.exit(7)
if '--output' in args:
    report=Path(args[-1])
    assert report.parent==run and report.suffix=='.json' and report.is_file() and report.stat().st_size==0
    assert report.stat().st_mode & 0o777==0o600
    if mode=='empty': print('{"no":"stdout fallback"}')
    elif mode=='bad': report.write_text('fixture-private-raw')
    elif mode=='list': report.write_text('[]')
    elif mode=='large': report.write_bytes(b'{"x":"'+b'x'*(1024*1024)+b'"}')
    elif mode=='soft':
        report.unlink()
        report.symlink_to(root/'old')
    elif mode=='hard': os.link(report,root/'hard')
    elif mode=='replaced':
        report.unlink()
        report.write_text('{"x":1}')
        report.chmod(0o600)
    elif mode=='public':
        report.write_text('{}')
        report.chmod(0o644)
    else: report.write_text('{"synthetic":true}')
"#;

fn fixture(test: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if let Some(path) = env::var_os("AD_PROBE_ISOLATED_FIXTURE") {
        let root = PathBuf::from(path);
        ensure!(
            root.parent() == Some(Path::new("/tmp"))
                && root
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("ad-probe-test-")
        );
        for (key, name) in [
            ("AGENTDROME_CODEX_BIN", "fake-codex"),
            ("AGENTDROME_LMFPD_BIN", "fake-lmfpd"),
        ] {
            ensure!(env::var_os(key).map(PathBuf::from) == Some(root.join(name)));
            ensure!(fs::read_to_string(root.join(name))? == MOCK);
        }
        return test(&root);
    }
    let temp = Builder::new()
        .prefix("ad-probe-test-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let root = temp.path();
    for home in ["selected", "lower", ".codex"] {
        fs::create_dir(root.join(home))?;
    }
    for name in ["fake-codex", "fake-lmfpd"] {
        fs::write(root.join(name), MOCK)?;
        fs::set_permissions(root.join(name), Permissions::from_mode(0o700))?;
    }
    fs::write(root.join("mode"), "ok")?;
    let output = Command::new(env::current_exe()?)
        .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
        .current_dir(root)
        .env_clear()
        .env("AD_PROBE_ISOLATED_FIXTURE", root)
        .env("HOME", root)
        .env("CODEX_HOME", root.join("lower"))
        .env("AGENTDROME_CODEX_HOME", root.join("selected"))
        .env("AGENTDROME_CODEX_BIN", root.join("fake-codex"))
        .env("AGENTDROME_LMFPD_BIN", root.join("fake-lmfpd"))
        .env("PATH", root)
        .env("OPENAI_API_KEY", "fixture-private")
        .env("HTTPS_PROXY", "fixture-private")
        .env("AGENTDROME_VAULT_KEY_FILE", "fixture-private")
        .env("NODE_OPTIONS", "fixture-private")
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    assert!(!text.contains("fixture-private"));
    Ok(())
}

fn observe(root: &Path) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !root.join("observed").is_file() {
        ensure!(Instant::now() < deadline, "fixture did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let v = serde_json::from_slice(&fs::read(root.join("observed"))?)?;
    fs::remove_file(root.join("observed"))?;
    Ok(v)
}

#[test]
fn fixed_jobs_are_explicit_private_and_non_interactive() -> Result<()> {
    fixture(|root| {
        let mut previous = String::new();
        for fingerprint in [false, true] {
            let native = Native::resolve(fingerprint)?;
            let saved = serde_json::to_string(&native)?;
            assert!(!saved.contains(root.to_str().unwrap()));
            assert_eq!(native, serde_json::from_str(&saved)?);
            assert_eq!(
                native.local_programs()?["codex"],
                json!(root.join("fake-codex"))
            );
            assert!(!root.join("observed").exists());
            let report = native.spawn(MODEL)?.wait()?;
            let seen = observe(root)?;
            assert_eq!(seen["pid"], seen["group"]);
            assert_eq!(seen["mode"], "0o700");
            assert_eq!(seen["stdin"], "");
            let cwd = seen["cwd"].as_str().unwrap();
            assert_ne!(cwd, previous);
            previous = cwd.to_owned();
            assert!(cwd.starts_with("/tmp/agentdrome-probe-"));
            assert!(!Path::new(cwd).exists());
            assert_eq!(
                seen["env"],
                json!({"HOME":root,"CODEX_HOME":root.join("selected"),
                "PATH":SEARCH,"LANG":"C.UTF-8","TMPDIR":cwd})
            );
            if fingerprint {
                assert_eq!(report, Some(json!({"synthetic":true})));
                let output = seen["args"].as_array().unwrap().last().unwrap();
                assert_eq!(
                    seen["args"],
                    json!([
                        "--codex-cli",
                        "--codex-cli-path",
                        root.join("fake-codex"),
                        "-m",
                        MODEL,
                        "--count",
                        "1",
                        "-p",
                        "1",
                        "-n",
                        "1",
                        "-r",
                        "0",
                        "--no-update-check",
                        "--json",
                        "--output",
                        output
                    ])
                );
            } else {
                assert!(report.is_none());
                assert_eq!(
                    seen["args"],
                    json!([
                        "exec",
                        "--ephemeral",
                        "--skip-git-repo-check",
                        "--sandbox",
                        "read-only",
                        "--model",
                        MODEL,
                        PROMPT
                    ])
                );
            }
        }
        Ok(())
    })
}

#[test]
fn refuses_flags_commands_and_multiple_models() {
    for model in [
        "",
        "--help",
        "../foo",
        "a/b",
        "a,b",
        "a b",
        "a..b",
        "a\nb",
        "a;b",
        "a|b",
        "sk-demo",
        "SK-demo",
        "*.json",
        "$(true)",
        "模型",
        "foo:bar",
        &"x".repeat(161),
    ] {
        assert!(!Native::valid_model(model));
    }
    assert!(Native::valid_model("demo-1.2_x"));
}

#[test]
fn changed_program_and_profile_invalidate_approval() -> Result<()> {
    fixture(|root| {
        let old = Native::resolve(true)?;
        let kicker = Native::resolve(false)?;
        assert!(old.spawn("first,second").is_err());
        assert!(kicker.spawn("--override").is_err());
        let mut forged = serde_json::to_value(&old)?;
        forged["fingerprint"] = json!(false);
        assert!(
            serde_json::from_value::<Native>(forged)?
                .spawn(MODEL)
                .is_err()
        );
        let mut extra = serde_json::to_value(&old)?;
        extra["command"] = json!("ignored");
        assert!(serde_json::from_value::<Native>(extra).is_err());
        fs::write(root.join("fake-lmfpd"), format!("{MOCK}#new"))?;
        assert!(old.spawn(MODEL).is_err());
        assert!(kicker.local_programs().is_ok());
        let current = Native::resolve(true)?;
        fs::rename(root.join("selected"), root.join("archive"))?;
        fs::create_dir(root.join("selected"))?;
        assert!(current.spawn(MODEL).is_err());
        assert!(kicker.spawn(MODEL).is_err());
        let fresh = Native::resolve(false)?;
        fs::rename(root.join("fake-codex"), root.join("moved"))?;
        assert!(Native::resolve(false).is_err());
        symlink(root.join("moved"), root.join("fake-codex"))?;
        assert!(fresh.spawn(MODEL).is_err());
        fs::remove_dir(root.join("selected"))?;
        symlink(root.join("lower"), root.join("selected"))?;
        assert!(Native::resolve(false).is_err());
        assert!(!root.join("observed").exists());
        Ok(())
    })
}

#[test]
fn rejects_invalid_reports_without_leaking_output() -> Result<()> {
    fixture(|root| {
        let job = Native::resolve(true)?;
        fs::write(root.join("old"), r#"{"stale":true}"#)?;
        for mode in [
            "empty", "bad", "large", "soft", "hard", "replaced", "public", "list", "failed",
        ] {
            fs::write(root.join("mode"), mode)?;
            let err = job.spawn(MODEL)?.wait().unwrap_err();
            assert!(!format!("{err:?}").contains("fixture-private"));
            let seen = observe(root)?;
            assert!(!Path::new(seen["cwd"].as_str().unwrap()).exists());
        }
        assert_eq!(fs::read_to_string(root.join("old"))?, r#"{"stale":true}"#);
        Ok(())
    })
}

#[test]
fn cleanup_covers_timeout_cancel_drop_and_already_exited_leader() -> Result<()> {
    fixture(|root| {
        let job = Native::resolve(false)?;
        for action in ["cancel", "drop", "timeout", "orphan"] {
            fs::write(
                root.join("mode"),
                if action == "orphan" {
                    "orphan"
                } else {
                    "stall"
                },
            )?;
            let mut running = job.spawn(MODEL)?;
            let seen = observe(root)?;
            match action {
                "cancel" => {
                    let token = running.cancellation();
                    let waiter = thread::spawn(move || running.wait());
                    token.cancel();
                    assert!(waiter.join().unwrap().is_err());
                    token.cancel();
                }
                "timeout" => {
                    running.deadline = Instant::now();
                    assert!(running.wait().is_err());
                }
                "drop" => drop(running),
                _ => assert!(running.wait()?.is_none()),
            }
            assert!(!Path::new(seen["cwd"].as_str().unwrap()).exists());
        }
        thread::sleep(Duration::from_millis(750));
        assert!(!root.join("survived").exists());
        Ok(())
    })
}
