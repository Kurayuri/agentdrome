//! Executable JSON-RPC fixture. The native test image also acts as the fake
//! official CLI. No shell, provider installation, credential store or network.
use crate::spec;
use agentdrome_native_spec::Adapter;
use agentdrome_plugin_sdk::{Manifest, Visibility};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
};

fn role(name: &str) -> bool {
    env::current_exe().unwrap().file_stem().unwrap() == name
}

/// Linux builds normally dispatch to the full Linux backend. Only tests
/// substitute the same portable entry point used by native releases.
#[cfg(target_os = "linux")]
pub fn adapter() -> bool {
    role("fixture-adapter")
}

pub fn fake_cli(app: &str, fake: fn(&str, &str) -> i32) {
    let spec = spec(app).unwrap();
    if !role(spec.program) {
        return;
    }
    let args = env::args().skip(1).collect::<Vec<_>>().join(" ");
    let mode = fs::read_to_string("mode").unwrap_or_default();
    let mut trace = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("trace")
        .unwrap();
    writeln!(trace, "{args}").unwrap();
    drop(trace);
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    assert_eq!(
        PathBuf::from(env::var_os(spec.home_env).unwrap()),
        home.join("profile")
    );
    for key in [
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "AGENTDROME_HOST",
        "AGENTDROME_HOME",
        "AGENTDROME_PLUGIN_DATA",
        spec.binary_env,
        spec.override_env,
    ] {
        assert!(env::var_os(key).is_none(), "{key} must be removed");
    }
    eprintln!("private-fixture-stderr");
    if args == "--help" && mode == "legacy" {
        println!("No supported commands");
        process::exit(0);
    }
    if args == "--help" && mode == "oversized" {
        println!("{}", "x".repeat(1024 * 1024 + 10));
        process::exit(0);
    }
    if args == "--help" && mode == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(30));
        fs::write("late", "unexpected").unwrap();
    }
    process::exit(fake(&args, &mode));
}

pub struct Fixture<'a> {
    root: &'a Path,
    spec: &'static Adapter,
    plugin: PathBuf,
    cli: PathBuf,
}

impl<'a> Fixture<'a> {
    pub fn new(root: &'a Path, app: &str, native_plugin: &str) -> Self {
        let spec = spec(app).unwrap();
        let cli = root.join(format!("{}{}", spec.program, env::consts::EXE_SUFFIX));
        fs::copy(env::current_exe().unwrap(), &cli).unwrap();
        fs::create_dir(root.join("profile")).unwrap();
        fs::create_dir(root.join("host-workspace")).unwrap();
        let plugin = if cfg!(target_os = "linux") {
            let entry = root.join("fixture-adapter");
            fs::copy(env::current_exe().unwrap(), &entry).unwrap();
            entry
        } else {
            PathBuf::from(native_plugin)
        };
        Self {
            root,
            spec,
            plugin,
            cli,
        }
    }

    pub fn mode(&self, name: &str) {
        fs::write(self.root.join("mode"), name).unwrap();
        fs::write(self.root.join("trace"), "").unwrap();
    }

    pub fn trace(&self) -> String {
        fs::read_to_string(self.root.join("trace")).unwrap_or_default()
    }

    fn host(&self) -> Command {
        let mut host = Command::new(&self.plugin);
        host.env_clear()
            .current_dir(self.root.join("host-workspace"))
            .env("HOME", self.root)
            .env("USERPROFILE", self.root)
            .env("PATH", self.root)
            .env("AGENTDROME_HOST", self.root.join("agentdrome"))
            .env("AGENTDROME_HOME", self.root)
            .env("AGENTDROME_PLUGIN_DATA", self.root)
            .env(self.spec.binary_env, &self.cli)
            .env(self.spec.override_env, self.root.join("profile"))
            .env("OPENAI_API_KEY", "private-fixture-ambient")
            .env("GEMINI_API_KEY", "private-fixture-ambient")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        host.env("SystemRoot", env::var_os("SystemRoot").unwrap());
        host
    }

    fn exchange(&self, host: &mut Command, request: Value) -> Value {
        let mut child = host.spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "plugin crashed");
        assert!(output.stderr.is_empty(), "plugin leaked diagnostics");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("private-fixture"));
        assert!(!text.contains(self.root.file_name().unwrap().to_str().unwrap()));
        let reply: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(reply["id"], 1);
        reply
    }

    fn request(&self, capability: &str, phase: &str, preview: Value) -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":"invoke","params":{
            "node":"fixture","local_node":"fixture","app":self.spec.app,"instance":"default",
            "capability":capability,"phase":phase,"input":{},"preview":preview}})
    }

    fn direct(&self, capability: &str, phase: &str, preview: Value) -> Value {
        let request = self.request(capability, phase, preview);
        let reply = self.exchange(&mut self.host(), request);
        assert!(reply["error"].is_null(), "{reply}");
        reply["result"].clone()
    }

    pub fn query(&self, capability: &str) -> Value {
        self.direct(capability, "query", Value::Null)
    }

    pub fn collect(&self) -> Value {
        let preview = self.direct("quota.collect", "preview", Value::Null);
        self.direct("quota.collect", "apply", preview)
    }

    pub fn check_common(&self, sync_env: &str) {
        self.mode("");
        let result = self.exchange(
            &mut self.host(),
            json!({"jsonrpc":"2.0","id":1,"method":"manifest"}),
        );
        let manifest: Manifest = serde_json::from_value(result["result"].clone()).unwrap();
        assert_eq!(manifest.id, self.spec.owner);
        assert_eq!(manifest.apps, [self.spec.app]);
        assert_eq!(manifest.instances, ["default"]);
        assert!(manifest.permissions.is_empty() && manifest.requires.is_empty());
        assert_eq!(manifest.capabilities.len(), 5);
        for id in [
            "runtime.status",
            "account.status",
            "account.login",
            "account.verify",
            "quota.collect",
        ] {
            assert_eq!(manifest.find(id).unwrap().visibility, Visibility::Local);
        }

        let runtime = self.request("runtime.status", "query", Value::Null);
        let wrapper = self
            .root
            .join("host-workspace")
            .join(self.cli.file_name().unwrap());
        fs::write(&wrapper, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for host in [
            self.host().env_remove(self.spec.binary_env),
            self.host().env(self.spec.binary_env, &wrapper),
            self.host()
                .env(self.spec.binary_env, self.cli.file_name().unwrap()),
            self.host()
                .env(self.spec.override_env, self.root.join("absent")),
        ] {
            let status = self.exchange(host, runtime.clone());
            assert_eq!(status["result"]["reason"], "client_not_configured");
        }
        let login = self.query("account.login");
        let expected = match self.spec.program {
            "agy" => "agy",
            "codex" => "codex login",
            other => panic!("missing interactive login fixture for {other}"),
        };
        assert_eq!(login["command"], expected);
        for (field, bad) in [
            ("node", json!("other")),
            ("local_node", json!("")),
            ("app", json!("unknown")),
            ("input", json!({"account_id":"selected"})),
            ("instance", json!("desktop")),
            ("capability", json!("runtime.stop")),
        ] {
            let mut request = self.request("account.verify", "query", Value::Null);
            request["params"][field] = bad;
            assert!(self.exchange(&mut self.host(), request)["error"].is_object());
        }
        let preview = self.direct("quota.collect", "preview", Value::Null);
        assert_eq!(preview["network"], true);
        assert_eq!(preview["inference"], false);
        let sync = self.request("quota.collect", "apply", Value::Null);
        assert!(self.exchange(&mut self.host(), sync.clone())["error"].is_object());
        let direct = self.request("quota.collect", "apply", preview);
        assert!(
            self.exchange(
                self.host()
                    .env(self.spec.override_env, self.root)
                    .env(sync_env, "1"),
                direct
            )["error"]
                .is_object()
        );
        assert_eq!(self.trace(), "");
        let consented = self.exchange(self.host().env(sync_env, "1"), sync);
        assert_eq!(consented["result"]["status"], "ok", "{consented}");

        self.mode("legacy");
        assert_eq!(self.query("account.status")["status"], "unknown");
        assert_eq!(self.collect()["status"], "unsupported");
        assert_eq!(self.trace(), "--help\n--help\n");

        self.mode("oversized");
        assert_eq!(self.query("account.status")["status"], "unknown");
        assert_eq!(self.trace(), "--help\n");

        self.mode("");
        assert_eq!(self.query("account.status")["status"], "authenticated");
        let proof = self.query("account.verify");
        assert_eq!(proof["status"], "authenticated");
        assert_eq!(proof["scope"], "current_login");
        assert_eq!(proof["verified"], false);
        assert!(!self.trace().contains("usage"));
        assert!(!self.trace().contains("app-server"));
    }
}
