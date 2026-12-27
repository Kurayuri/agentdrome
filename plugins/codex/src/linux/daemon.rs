use super::rpc::Client;
use agentdrome_agent_adapter::runtime::{Desktop, Runtime, State};
use agentdrome_platform::{
    command::{executable, find, run},
    process::Process,
    proxy::Proxy,
};
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize;
use std::{path::PathBuf, process::Command, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Probe {
    status: String,
    socket_path: Option<PathBuf>,
    app_server_version: Option<String>,
}

pub struct Daemon(pub Option<PathBuf>);

impl Daemon {
    pub fn installed() -> Self {
        Self(agentdrome_platform::command::configured(
            "codex",
            "AGENTDROME_CODEX_BIN",
        ))
    }
    pub(super) fn command(bin: &std::path::Path) -> Command {
        let mut cmd = Command::new(bin);
        if let Some(home) = std::env::var_os("AGENTDROME_CODEX_HOME") {
            cmd.env("CODEX_HOME", home);
        }
        cmd
    }

    fn probe(&self) -> Result<Probe> {
        self.probe_in(None)
    }

    fn probe_in(&self, home: Option<&std::path::Path>) -> Result<Probe> {
        let bin = self.0.as_ref().context("Codex CLI is not installed")?;
        let mut cmd = Self::command(bin);
        if let Some(home) = home {
            cmd.env("CODEX_HOME", home);
            for name in [
                "OPENAI_API_KEY",
                "CODEX_API_KEY",
                "OPENAI_BASE_URL",
                "CODEX_ACCESS_TOKEN",
                "OPENAI_ORG_ID",
                "OPENAI_PROJECT_ID",
            ] {
                cmd.env_remove(name);
            }
        }
        let output = run(
            cmd.args(["app-server", "daemon", "version"]),
            Duration::from_secs(6),
        )?;
        ensure!(output.status.success(), "Codex daemon probe failed");
        serde_json::from_slice(&output.stdout).context("invalid Codex daemon status")
    }

    /// Some client versions ignore the selected home when probing their
    /// daemon. Never send even an account request to the default socket.
    pub(super) fn profile_socket(&self, home: &std::path::Path) -> Result<PathBuf> {
        ensure!(home.canonicalize()? == home, "invalid profile");
        let probe = self.probe_in(Some(home))?;
        ensure!(probe.status == "running", "profile daemon not running");
        let socket = probe
            .socket_path
            .context("missing Codex socket")?
            .canonicalize()?;
        ensure!(socket.starts_with(home), "daemon is not scoped to profile");
        Ok(socket)
    }

    pub fn profile(&self, home: &std::path::Path) -> Result<Client> {
        Client::connect(&self.profile_socket(home)?)
    }

    pub fn connect(&self) -> Result<(Client, Option<String>)> {
        let probe = self.probe()?;
        ensure!(probe.status == "running", "Codex daemon is not running");
        let rpc = Client::connect(&probe.socket_path.context("missing Codex socket")?)?;
        Ok((rpc, probe.app_server_version))
    }

    fn manage(&self, action: &str, proxy: &Proxy) -> Result<()> {
        let bin = self.0.as_ref().context("Codex CLI is not installed")?;
        let mut cmd = Self::command(bin);
        cmd.args(["app-server", "daemon", action]);
        if action == "start" {
            proxy.configure(&mut cmd, false)?;
        }
        let output = run(&mut cmd, Duration::from_secs(12))?;
        ensure!(output.status.success(), "Codex daemon {action} failed");
        Ok(())
    }
}

impl Runtime for Daemon {
    fn preflight(&self, proxy: &Proxy) -> Result<()> {
        let bin = self.0.as_ref().context("Codex CLI is not installed")?;
        proxy.configure(&mut Self::command(bin), false)
    }

    fn inspect(&self) -> Result<State> {
        if self.0.is_none() {
            return Ok(State::new("daemon", "unavailable"));
        }
        let Ok(probe) = self.probe() else {
            return Ok(State::new("daemon", "unknown"));
        };
        let mut state = match probe.status.as_str() {
            "running" => {
                let process = probe
                    .socket_path
                    .as_ref()
                    .and_then(|socket| Client::connect(socket).ok())
                    .and_then(|server| Process::inspect(server.peer).ok());
                match process {
                    Some(process) => State::running("daemon", &process),
                    None => State::new("daemon", "unhealthy"),
                }
            }
            "stopped" | "notRunning" | "not_running" => State::new("daemon", "stopped"),
            _ => State::new("daemon", "unknown"),
        };
        state.version = probe.app_server_version;
        Ok(state)
    }

    fn start(&self, proxy: &Proxy) -> Result<()> {
        self.manage("start", proxy)
    }

    fn stop(&self, expected: &State) -> Result<()> {
        let (rpc, _) = self.connect()?;
        ensure!(
            expected.matches(&Process::inspect(rpc.peer)?),
            "Codex daemon changed"
        );
        drop(rpc);
        self.manage("stop", &Proxy::default())
    }
}

pub fn desktop() -> impl Runtime {
    let base = find("chatgpt").and_then(|bin| bin.parent().map(|d| d.to_owned()));
    let executable = base
        .as_ref()
        .and_then(|dir| executable(&dir.join("ChatGPT")));
    let bundled = base
        .as_ref()
        .and_then(|dir| agentdrome_platform::command::executable(&dir.join("resources/codex")));
    Desktop {
        executable,
        prepare: move |cmd: &mut Command, proxy: &Proxy, apply: bool| {
            let daemon = Daemon(bundled.clone());
            let state = daemon.inspect()?;
            ensure!(
                matches!(state.status, "running" | "stopped"),
                "ChatGPT bundled Codex daemon is not available"
            );
            if !apply {
                return Ok(());
            }
            if state.status == "stopped" {
                daemon.start(proxy)?;
            }
            ensure!(
                daemon.inspect()?.status == "running",
                "ChatGPT bundled Codex daemon is not available"
            );
            cmd.env("CODEX_APP_SERVER_USE_LOCAL_DAEMON", "1")
                .env_remove("CODEX_CLI_PATH")
                .env_remove("CODEX_APP_SERVER_FORCE_CLI");
            Ok(())
        },
    }
}
