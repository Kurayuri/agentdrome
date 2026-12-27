//! Linux persistent SSH workspace. The app's bundled language server is excluded.
pub(super) mod diagnostics;
mod install;
pub(super) mod update;

use agentdrome_agent_adapter::runtime::{Runtime, State};
use agentdrome_platform::{
    command::detached,
    files::{home, read_owned},
    process::{self, Process},
    proxy::Proxy,
};
use anyhow::{Context as _, Result, bail, ensure};
use install::{InstallLock, Release};
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    io::Read,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const WORKSPACE: &str = "agy-hub-ssh";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Discovery {
    pid: u32,
    http_port: u16,
    csrf_token: String,
    ls_version: Option<String>,
}

struct Running {
    process: Process,
    data: Discovery,
}

impl Running {
    fn request(&self, method: Option<&str>) -> Result<reqwest::blocking::Response> {
        let port = self.data.http_port;
        ensure!(
            process::owns_loopback(&self.process, port)?,
            "Hub socket owner could not be verified"
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?;
        let origin = format!("http://127.0.0.1:{port}");
        let response = if let Some(method) = method {
            client
                .post(format!(
                    "{origin}/exa.language_server_pb.LanguageServerService/{method}"
                ))
                .header("x-codeium-csrf-token", &self.data.csrf_token)
                .header("Connect-Protocol-Version", "1")
                .json(&serde_json::json!({}))
                .send()?
        } else {
            client.get(format!("{origin}/healthz")).send()?
        };
        ensure!(response.status() == 200, "Hub check failed");
        Ok(response)
    }
}

pub struct Hub {
    root: PathBuf,
    discovery: PathBuf,
    state: PathBuf,
}

fn flags_match(args: &[String]) -> bool {
    let flag = |key: &str| {
        args.iter().enumerate().rev().find_map(|(i, arg)| {
            let (name, value) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(n, v)| (n, Some(v)));
            if name != key {
                return None;
            }
            if key == "--persistent_mode" {
                return Some(value.unwrap_or("true"));
            }
            value.or_else(|| args.get(i + 1).map(String::as_str))
        })
    };
    flag("--workspace_id") == Some(WORKSPACE)
        && flag("--persistent_mode") == Some("true")
        && flag("--app_data_dir") == Some("antigravity")
        && flag("--subclient_type") == Some("hub")
}

impl Hub {
    pub fn local() -> Result<Self> {
        let root = home()?.join(".antigravity-hub-server");
        let name = format!("{:x}", Sha256::digest(WORKSPACE));
        let discovery =
            super::gemini_dir()?.join(format!("antigravity/daemon/ls_{}.json", &name[..16]));
        let state = env::var_os("AGENTDROME_PLUGIN_DATA")
            .map(PathBuf::from)
            .context("missing Hub plugin storage")?;
        ensure!(state.is_absolute(), "invalid Hub plugin storage");
        Ok(Self {
            root,
            discovery,
            state,
        })
    }

    fn read(&self) -> Result<Option<Discovery>> {
        if !self.discovery.try_exists()? {
            return Ok(None);
        }
        let data: Discovery = serde_json::from_slice(&read_owned(&self.discovery, 65536)?)
            .context("invalid SSH Hub discovery record")?;
        ensure!(
            data.pid > 1 && data.http_port > 0 && !data.csrf_token.is_empty(),
            "incomplete Hub discovery record"
        );
        let marker = self.discovery.with_extension("json.host");
        if marker.try_exists()? {
            let marker = String::from_utf8(read_owned(&marker, 4096)?)?;
            let fields = marker.split_whitespace().collect::<Vec<_>>();
            ensure!(fields.len() == 2, "invalid Hub host marker");
            if fields[1] == data.pid.to_string() {
                ensure!(
                    fields[0] == install::hostname()?,
                    "another host owns this SSH Hub"
                );
            }
        }
        Ok(Some(data))
    }

    fn discover(&self) -> Result<Option<Running>> {
        let data = self.read()?;
        let root = self.root.join("bin");
        let root = if root.try_exists()? {
            root.canonicalize()?
        } else {
            root
        };
        let mut found = None;
        for p in process::matching(|path| {
            path.file_name().is_some_and(|n| n == "language_server")
                && path.parent().and_then(Path::parent) == Some(&root)
        })? {
            if !flags_match(&p.args()?) {
                continue;
            }
            ensure!(found.is_none(), "multiple SSH Hub processes");
            found = Some(p);
        }
        match (data, found) {
            (Some(data), Some(process)) if data.pid == process.pid => {
                Ok(Some(Running { process, data }))
            }
            (Some(data), None) if Path::new("/proc").join(data.pid.to_string()).exists() => {
                bail!("Hub PID identity is uncertain")
            }
            (_, None) => Ok(None),
            _ => bail!("Hub process and discovery file disagree"),
        }
    }

    pub fn authenticated(&self) -> Result<Option<bool>> {
        let Some(running) = self.discover()? else {
            return Ok(None);
        };
        let response = running.request(Some("GetAuthStatus"))?;
        let data: Value = serde_json::from_reader(response.take(512 * 1024))
            .context("invalid Hub authentication status")?;
        Ok(data["authResult"]["hasValidAuth"].as_bool())
    }

    fn launch(&self, release: &Release, proxy: &Proxy) -> Result<()> {
        let token = Uuid::new_v4().to_string();
        let version = release.version.to_string();
        let mut cmd = Command::new(&release.binary);
        proxy.configure(&mut cmd, false)?;
        cmd.current_dir(home()?)
            .args([
                "--standalone",
                "--override_ide_name",
                "antigravity",
                "--subclient_type",
                "hub",
                "--override_ide_version",
                &version,
                "--override_user_agent_name",
                "antigravity",
                "--https_server_port",
                "0",
                "--app_data_dir",
                "antigravity",
                "--api_server_url",
                "https://generativelanguage.googleapis.com",
                "--cloud_code_endpoint",
                "https://daily-cloudcode-pa.googleapis.com",
                "--enable_sidecars",
                "--persistent_mode",
                "--workspace_id",
                WORKSPACE,
            ])
            .env("ANTIGRAVITY_SERVER_CSRF_TOKEN", &token)
            .env("ANTIGRAVITY_VSCODE_HOST", "1")
            .env("AGY_REQUIRE_AUTHENTICATED_UI_BOOTSTRAP", "1");
        for key in [
            "DISPLAY",
            "XAUTHORITY",
            "SSH_AUTH_SOCK",
            "SSH_AGENT_PID",
            "ANTIGRAVITY_CSRF_TOKEN",
            "ANTIGRAVITY_LS_ADDRESS",
        ] {
            cmd.env_remove(key);
        }
        if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR") {
            let bus = Path::new(&runtime).join("bus");
            if bus.metadata().is_ok_and(|m| m.file_type().is_socket()) {
                cmd.env(
                    "DBUS_SESSION_BUS_ADDRESS",
                    format!("unix:path={}", bus.display()),
                );
            }
        }
        ensure!(self.discover()?.is_none(), "SSH Hub started concurrently");
        let mut child = detached(&mut cmd)?;
        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline {
            if child.try_wait()?.is_some() {
                bail!("SSH Hub exited during startup")
            }
            if let Ok(Some(running)) = self.discover()
                && running.process.pid == child.id()
                && running.process.exe == release.binary
                && running.data.csrf_token == token
                && running.request(None).is_ok()
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(180));
        }
        let _ = child.kill();
        let _ = child.wait();
        bail!("SSH Hub startup timed out")
    }
}

impl Runtime for Hub {
    fn preflight(&self, proxy: &Proxy) -> Result<()> {
        let release = self
            .selected(true)?
            .context("install the Antigravity SSH Hub first")?;
        proxy.configure(&mut Command::new(release.binary), false)
    }
    fn launch_review(&self) -> Result<Option<Value>> {
        self.launch_receipt().map(Some)
    }
    fn inspect(&self) -> Result<State> {
        if let Some(running) = self.discover()? {
            let mut state = State::running("hub", &running.process);
            state.version = running.data.ls_version.clone();
            if running.request(None).is_err() {
                state.status = "unhealthy";
            }
            return Ok(state);
        }
        let Some(release) = self.selected(false)? else {
            return Ok(State::new("hub", "unavailable"));
        };
        let mut state = State::new("hub", "stopped");
        state.version = Some(release.version.to_string());
        Ok(state)
    }

    fn lock(&self) -> Result<impl Sized> {
        InstallLock::acquire(&self.root)
    }

    fn start(&self, proxy: &Proxy) -> Result<()> {
        let release = self
            .selected(true)?
            .context("install the Antigravity SSH Hub first")?;
        self.launch(&release, proxy)
    }

    fn stop(&self, expected: &State) -> Result<()> {
        let running = self.discover()?.context("SSH Hub is not running")?;
        ensure!(expected.matches(&running.process), "SSH Hub changed");
        running.process.stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn match_only_the_persistent_ssh_workspace() {
        let mut args = "--workspace_id=agy-hub-ssh --subclient_type hub --persistent_mode --app_data_dir antigravity"
            .split_whitespace().map(String::from).collect::<Vec<_>>();
        assert!(flags_match(&args));
        args.push("--persistent_mode=false".into());
        assert!(!flags_match(&args));
    }

    #[test]
    fn shared_home_marker_cannot_be_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub {
            root: dir.path().into(),
            discovery: dir.path().join("ls.json"),
            state: dir.path().into(),
        };
        fs::write(
            &hub.discovery,
            r#"{"pid":997,"httpPort":7,"csrfToken":"fake"}"#,
        )
        .unwrap();
        fs::write(dir.path().join("ls.json.host"), "not-this-machine 997").unwrap();
        assert!(hub.read().is_err());
    }
}
