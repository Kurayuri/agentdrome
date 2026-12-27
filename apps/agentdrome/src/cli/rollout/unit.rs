//! Prove which generated user unit and process own the local endpoint.
//! Neither preview nor health checks may fall back to opening the database.
use super::{
    Plan,
    release::{Release, uid},
    service::{Unit, render_for, systemctl},
};
use crate::{
    client::{Client, is_running},
    http::Endpoint,
};
use agentdrome_contracts::Snapshot;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
pub(super) struct Manager {
    pub pid: Option<u32>,
    pub enabled: bool,
    pub stale: bool,
}

impl Manager {
    pub fn read(unit: &Unit) -> Result<Self> {
        let meta = unit.path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == uid()? && meta.nlink() == 1 && meta.mode() & 0o022 == 0,
            "unsafe user unit"
        );
        let show = systemctl(&[
            "show",
            &unit.name,
            "--all",
            "--property=LoadState,FragmentPath,DropInPaths,NeedDaemonReload,ActiveState,SubState,MainPID,UnitFileState",
        ])?;
        let fields: BTreeMap<_, _> = show.lines().filter_map(|v| v.split_once('=')).collect();
        let get = |name| {
            fields
                .get(name)
                .copied()
                .context("incomplete systemd status")
        };
        ensure!(
            get("LoadState")? == "loaded"
                && Path::new(get("FragmentPath")?) == unit.path
                && get("DropInPaths")?.is_empty(),
            "expected the managed unit without overrides"
        );
        let pid: u32 = get("MainPID")?.parse()?;
        let pid = match (get("ActiveState")?, get("SubState")?, pid) {
            ("active", "running", 1..) => Some(pid),
            ("inactive", "dead", 0) | ("failed", "failed", 0) => None,
            _ => anyhow::bail!("user service is changing state; check service status"),
        };
        let flag = |key, yes, no| -> Result<bool> {
            let value = get(key)?;
            ensure!(value == yes || value == no, "unsupported systemd {key}");
            Ok(value == yes)
        };
        Ok(Self {
            pid,
            enabled: flag("UnitFileState", "enabled", "disabled")?,
            stale: flag("NeedDaemonReload", "yes", "no")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Options {
    port: u16,
    peer: Option<SocketAddr>,
    web: bool,
}

impl Options {
    pub fn matches_current_process(&self, home: &Path, target: &Path) -> Result<bool> {
        let (dir, actual) = Self::process(home, std::process::id())?;
        Ok(dir == target && actual == *self)
    }

    pub fn render(&self, unit: &Unit, home: &Path, dir: &Path) -> Result<String> {
        let web = self.web.then(|| dir.join("web"));
        Ok(unit.marked(&render_for(
            &dir.join("agentdrome"),
            home,
            self.port,
            self.peer,
            web,
        )?))
    }

    fn process(home: &Path, pid: u32) -> Result<(PathBuf, Self)> {
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let executable = proc.join("exe");
        let path = executable.read_link()?;
        let running = executable.metadata()?;
        let installed = path.symlink_metadata()?;
        ensure!(
            running.ino() == installed.ino()
                && running.dev() == installed.dev()
                && path.file_name().is_some_and(|v| v == "agentdrome"),
            "the running host does not match the installed executable"
        );
        let dir = path.parent().context("missing host directory")?.to_owned();
        let bytes = fs::read(proc.join("cmdline"))?;
        let mut args = std::str::from_utf8(&bytes)?
            .split_terminator('\0')
            .peekable();
        for expected in [
            path.to_str().context("invalid executable path")?,
            "--home",
            home.to_str().context("invalid data path")?,
            "serve",
            "--port",
        ] {
            ensure!(
                args.next() == Some(expected),
                "unexpected service arguments"
            );
        }
        let port = args.next().context("missing port")?.parse()?;
        let peer = args
            .next_if_eq(&"--peer-listen")
            .map(|_| {
                Ok::<SocketAddr, anyhow::Error>(
                    args.next().context("missing peer address")?.parse()?,
                )
            })
            .transpose()?;
        let web = args.next_if_eq(&"--web-dir").is_some();
        if web {
            ensure!(
                Path::new(args.next().context("missing Web directory")?) == dir.join("web"),
                "only Web assets in the installed distribution can be updated"
            );
        }
        ensure!(
            port != 0 && args.next().is_none(),
            "unsupported service arguments"
        );
        ensure!(
            !fs::read(proc.join("environ"))?
                .split(|&v| v == 0)
                .any(|v| v.starts_with(b"AGENTDROME_PLUGIN_DIR=")),
            "external plugin directories cannot be updated as a distribution"
        );
        Ok((dir, Self { port, peer, web }))
    }
}

pub(super) struct Live {
    pub dir: PathBuf,
    pub options: Options,
    pub version: Option<String>,
    pub enabled: BTreeSet<String>,
}

pub(super) fn version(text: &str) -> Result<[u64; 3]> {
    ensure!(
        text.len() <= 64
            && text
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || b".-+".contains(&v)),
        "invalid host version"
    );
    let mut parts = text.split(['-', '+']).next().unwrap_or_default().split('.');
    let mut result = [0; 3];
    for number in &mut result {
        *number = parts.next().context("expected X.Y.Z")?.parse()?;
    }
    ensure!(parts.next().is_none(), "invalid host version");
    Ok(result)
}

// Preview must not invoke a plugin. Older snapshot handlers may execute
// one during discovery; read the live identity and version only on apply.
pub(super) fn process(unit: &Unit, home: &Path, manager: Manager) -> Result<Live> {
    let pid = manager.pid.context("expected a running service")?;
    ensure!(
        !manager.stale && is_running(home)?,
        "expected the current unit to own this home"
    );
    let (dir, options) = Options::process(home, pid)?;
    let rendered = options.render(unit, home, &dir)?;
    ensure!(
        unit.existing()?.as_ref() == Some(&rendered),
        "unit does not match the running service"
    );
    Ok(Live {
        dir,
        options,
        version: None,
        enabled: BTreeSet::new(),
    })
}

pub(super) async fn inspect(
    unit: &Unit,
    home: &Path,
    node_id: &str,
    manager: Manager,
) -> Result<Live> {
    let Live { dir, options, .. } = process(unit, home, manager)?;
    ensure!(
        super::journal::private_file(&home.join("endpoint.json"))?,
        "missing endpoint"
    );
    let endpoint = Endpoint::read(home)?;
    ensure!(endpoint.port == options.port, "wrong service endpoint");
    let client = Client::Running(endpoint);
    let value = timeout(
        Duration::from_secs(3),
        client.rpc("snapshot", json!({"node":""})),
    )
    .await??;
    let snapshot: Snapshot = serde_json::from_value(value)?;
    ensure!(snapshot.node.id == node_id, "local node ID mismatch");
    if let Some(v) = &snapshot.host_version {
        version(v)?;
    }
    ensure!(
        snapshot
            .plugins
            .iter()
            .all(|v| !v.builtin || !v.enabled || v.status == "ready"),
        "check enabled bundled plugins with plugin doctor"
    );
    ensure!(
        Manager::read(unit)? == manager,
        "service changed during health check"
    );
    Ok(Live {
        dir,
        options,
        version: snapshot.host_version,
        enabled: snapshot
            .plugins
            .into_iter()
            .filter(|p| p.builtin && p.enabled)
            .map(|p| p.manifest.id)
            .collect(),
    })
}

pub(super) async fn healthy(unit: &Unit, plan: &Plan, target: &Release) -> Result<Manager> {
    let required = plan.source_builtins()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let manager = Manager::read(unit)?;
        ensure!(manager.pid.is_some(), "service stopped during startup");
        match inspect(unit, &plan.home, &plan.node_id, manager).await {
            Ok(live) => {
                ensure!(
                    live.dir == target.dir
                        && live.options == plan.options
                        && live.version == target.version,
                    "running distribution, options or version do not match the plan"
                );
                ensure!(
                    required.is_subset(&live.enabled),
                    "running service lost an enabled bundled plugin"
                );
                return Ok(manager);
            }
            Err(e) if Instant::now() >= deadline => {
                return Err(e.context("service health check failed"));
            }
            Err(_) => sleep(Duration::from_millis(250)).await,
        }
    }
}
