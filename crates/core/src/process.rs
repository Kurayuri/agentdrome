//! One invocation per process. Stderr is never forwarded to the public API.
use crate::{
    backend::{Event, Session},
    internal_error,
    registry::bad,
    storage::private_dir,
};
use agentdrome_contracts::{Call, Fault, MAX_FRAME, Manifest, Outcome};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    runtime::Handle,
    time::timeout,
};

#[cfg(all(test, unix))]
pub(crate) mod fixture;
#[cfg(all(test, target_os = "linux"))]
mod tests;

pub(crate) struct Process {
    child: OwnedChild,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

// Keep ownership across cancellation of a read, a callback, or the final
// wait itself. The protocol can still close stdin separately before waiting.
struct OwnedChild {
    process: Option<Child>,
    runtime: Handle,
}

impl OwnedChild {
    async fn wait(&mut self) -> Outcome<ExitStatus> {
        let child = self.process.as_mut().ok_or_else(wire)?;
        let status = child.wait().await.map_err(|_| wire())?;
        self.process = None;
        Ok(status)
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        let Some(mut child) = self.process.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // kill_on_drop alone leaves reaping to another SIGCHLD delivery.
        // Terminate immediately, then keep the owned child until wait returns.
        let _ = child.start_kill();
        self.runtime.spawn(async move {
            let _ = timeout(Duration::from_secs(2), child.wait()).await;
        });
    }
}

fn wire() -> Fault {
    Fault::new(
        "plugin_protocol",
        "Plugin returned an invalid or incomplete JSON-RPC frame",
    )
}
impl Process {
    fn command(exe: &Path, home: &Path, plugin: &str, extra_env: &[&str]) -> Outcome<Command> {
        let dir = home.join("data").join(plugin);
        private_dir(&dir).map_err(internal_error)?;
        let mut command = Command::new(exe);
        // Never inherit admin/CI tokens, ambient provider keys, or unrelated secrets.
        command.env_clear();
        for key in [
            "HOME",
            "PATH",
            "USER",
            "LOGNAME",
            "SHELL",
            "DISPLAY",
            "XAUTHORITY",
            "WAYLAND_DISPLAY",
            "LANG",
            "LC_ALL",
            "TERM",
            "XDG_RUNTIME_DIR",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_CURRENT_DESKTOP",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "ALL_PROXY",
            "https_proxy",
            "http_proxy",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
            "TMPDIR",
            "SystemRoot",
            "LOCALAPPDATA",
            "USERPROFILE",
            "APPDATA",
            "PATHEXT",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ]
        .into_iter()
        .chain(extra_env.iter().copied())
        {
            if let Some(val) = std::env::var_os(key) {
                command.env(key, val);
            }
        }
        command
            .env("AGENTDROME_HOME", home)
            .env("AGENTDROME_PLUGIN_DATA", &dir)
            .env(
                "AGENTDROME_HOST",
                std::env::current_exe().map_err(internal_error)?,
            )
            .current_dir(&dir)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command)
    }

    pub fn spawn(exe: &Path, home: &Path, plugin: &str, extra_env: &[&str]) -> Outcome<Self> {
        Self::from_spawn(Self::command(exe, home, plugin, extra_env)?.spawn())
    }

    async fn start_discovery(exe: &Path, home: &Path) -> Outcome<Self> {
        let mut command = Self::command(exe, home, "_discovery", &[])?;
        // Another thread can fork while the staged file is open for writing.
        // Linux keeps that writer until the other child closes its CLOEXEC
        // descriptors. Only ETXTBSY proves this exec never entered the program.
        // Stay inside describe's deadline. Never replay an invocation or RPC.
        #[cfg(target_os = "linux")]
        for millis in [1, 2, 4, 8, 16] {
            match command.spawn() {
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                    tokio::time::sleep(Duration::from_millis(millis)).await;
                }
                result => return Self::from_spawn(result),
            }
        }
        Self::from_spawn(command.spawn())
    }

    fn from_spawn(result: std::io::Result<tokio::process::Child>) -> Outcome<Self> {
        let mut child = result
            .map_err(|_| Fault::new("plugin_unavailable", "Cannot start plugin executable"))?;
        let input = child.stdin.take();
        let output = child.stdout.take();
        let child = OwnedChild {
            process: Some(child),
            runtime: Handle::current(),
        };
        Ok(Self {
            input: input.ok_or_else(wire)?,
            output: BufReader::new(output.ok_or_else(wire)?),
            child,
        })
    }
    pub async fn send(&mut self, value: Value) -> Outcome<()> {
        let mut data = serde_json::to_vec(&value).map_err(|_| wire())?;
        if data.len() >= MAX_FRAME {
            return Err(Fault::new("size_limit", "Plugin frame exceeds limit"));
        }
        data.push(b'\n');
        self.input.write_all(&data).await.map_err(|_| wire())
    }
    pub async fn recv(&mut self) -> Outcome<Value> {
        let mut data = Vec::new();
        (&mut self.output)
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut data)
            .await
            .map_err(|_| wire())?;
        if data.len() > MAX_FRAME || data.last() != Some(&b'\n') {
            return Err(wire());
        }
        let v: Value = serde_json::from_slice(&data).map_err(|_| wire())?;
        if v["jsonrpc"] != "2.0" {
            return Err(wire());
        }
        Ok(v)
    }
    pub async fn invoke(&mut self, call: &Call, resolved: Value) -> Outcome<()> {
        self.send(
            json!({"jsonrpc":"2.0","method":"invoke","params":call,"resolved":resolved,"id":1}),
        )
        .await
    }
    pub async fn next(mut self: Box<Self>) -> Outcome<Event> {
        let mut frame = self.recv().await?;
        match frame["method"].as_str() {
            Some("host.emit") => Ok(Event::Emit(
                Session::ProcessV1(self),
                frame["params"].take(),
            )),
            Some(method @ ("host.call" | "host.call_many")) => Ok(Event::Request {
                next: Session::ProcessV1(self),
                batch: method == "host.call_many",
                id: frame["id"].take(),
                params: frame["params"].take(),
            }),
            Some(_) => Err(bad("Unsupported host callback")),
            None => self.finish(frame).await.map(Event::Complete),
        }
    }

    pub async fn respond(&mut self, id: Value, result: Outcome<Value>) -> Outcome<()> {
        let reply = match result {
            Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
            Err(e) => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":e.message}}),
        };
        self.send(reply).await
    }

    async fn finish(mut self, frame: Value) -> Outcome<Value> {
        drop(self.input);
        let status = self.child.wait().await?;
        if !status.success()
            || frame["id"] != 1
            || frame.get("method").is_some()
            || frame.get("error").is_some() == frame.get("result").is_some()
        {
            return Err(wire());
        }
        if let Some(msg) = frame.get("error") {
            let text = msg["message"].as_str().unwrap_or("Plugin refused request");
            return Err(Fault::new(
                "plugin_error",
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(384)
                    .collect::<String>(),
            ));
        }
        Ok(frame["result"].clone())
    }
}

pub async fn describe(exe: &Path, home: &Path) -> Outcome<Manifest> {
    timeout(Duration::from_secs(5), async {
        let mut p = Process::start_discovery(exe, home).await?;
        p.send(json!({"jsonrpc":"2.0","method":"manifest","params":{},"id":1}))
            .await?;
        let msg = p.recv().await?;
        let manifest = p.finish(msg).await.map_err(|mut fault| {
            // Discovery errors may be surfaced in the registry and CLI. The
            // program's diagnostic can include a local path or private data.
            if fault.code == "plugin_error" {
                fault.message = "Plugin declined the manifest request".into();
            }
            fault
        })?;
        serde_json::from_value(manifest).map_err(|_| wire())
    })
    .await
    .map_err(|_| Fault::new("plugin_timeout", "Plugin discovery timed out"))?
}
