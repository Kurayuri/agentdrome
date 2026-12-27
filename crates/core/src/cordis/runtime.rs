//! Pin a private copy of the exact bytes approved by the host. Resource
//! discovery never resolves an npm package or depends on the builder's tree.
use super::{CordisPlugin, deadline, unavailable};
use crate::private_dir;
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
use ring::digest::{SHA256, digest};
use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::timeout,
};

const INVENTORY: &str = include_str!("../../../../runtime/cordis/SHA256SUMS");
const SUMS: &str = "SHA256SUMS";

fn invalid() -> Fault {
    Fault::new(
        "cordis_runtime_invalid",
        "Restore the matching runtime/cordis directory from this release.",
    )
}

fn missing() -> Fault {
    Fault::new(
        "cordis_node_missing",
        "Install Node.js 24 locally. Set AGENTDROME_NODE_BIN to its absolute path or add node to PATH.",
    )
}

fn version() -> Fault {
    Fault::new(
        "cordis_node_version",
        "Cordis requires Node.js 24. Select a local Node.js 24 executable with AGENTDROME_NODE_BIN.",
    )
}

fn read(path: &Path) -> Outcome<Vec<u8>> {
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| invalid())?;
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_FRAME as u64 {
        return Err(invalid());
    }
    let mut data = Vec::new();
    file.take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid())?;
    if data.len() > MAX_FRAME {
        return Err(invalid());
    }
    Ok(data)
}

fn copy_verified(path: &Path, bytes: &[u8]) -> Outcome<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|_| unavailable())
}

fn snapshot(source: &Path, dest: Option<&Path>) -> Outcome<()> {
    let mut expected = HashMap::new();
    let mut dirs = HashSet::new();
    for row in INVENTORY.lines() {
        let (hash, name) = row.split_once("  ").ok_or_else(invalid)?;
        let path = Path::new(name);
        if name.split('/').any(|s| matches!(s, "" | "." | ".."))
            || expected.insert(path, hash).is_some()
        {
            return Err(invalid());
        }
        dirs.extend(path.ancestors().skip(1));
    }
    if !expected.contains_key(Path::new("bootstrap.mjs"))
        || !source.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        return Err(invalid());
    }
    let mut found_sums = false;
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(source.join(&folder)).map_err(|_| invalid())? {
            let entry = entry.map_err(|_| invalid())?;
            let name = folder.join(entry.file_name());
            let kind = entry.file_type().map_err(|_| invalid())?;
            if kind.is_dir() && dirs.contains(name.as_path()) {
                if let Some(dest) = dest {
                    fs::create_dir(dest.join(&name)).map_err(|_| unavailable())?;
                }
                pending.push(name);
                continue;
            }
            if !kind.is_file() {
                return Err(invalid());
            }
            if name == Path::new(SUMS) {
                if read(&entry.path())? != INVENTORY.as_bytes() {
                    return Err(invalid());
                }
                found_sums = true;
                continue;
            }
            let hash = expected.remove(name.as_path()).ok_or_else(invalid)?;
            let data = read(&entry.path())?;
            if hex::encode(digest(&SHA256, &data)) != hash {
                return Err(invalid());
            }
            if let Some(dest) = dest {
                copy_verified(&dest.join(&name), &data)?;
            }
        }
    }
    if !found_sums || !expected.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn node_path(selected: Option<&Path>, search: &std::ffi::OsStr) -> Outcome<PathBuf> {
    let binary = |path: &Path| {
        path.is_absolute()
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
    };
    let node = match selected {
        Some(path) if binary(path) => path.to_path_buf(),
        Some(_) => return Err(missing()),
        None => env::split_paths(search)
            .map(|dir| dir.join("node"))
            .find(|path| binary(path))
            .ok_or_else(missing)?,
    };
    node.canonicalize().map_err(|_| missing())
}

fn command(node: &Path, dir: &Path) -> Command {
    let mut child = Command::new(node);
    child
        .env_clear()
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    child
}

pub(super) async fn terminate(child: &mut Child) {
    if let Some(pid) = child.id() {
        // Both version checks and workers run in their own process group.
        // This is still our unreaped leader. Never signal a reaped PID.
        unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        let _ = child.start_kill();
        let _ = timeout(Duration::from_secs(2), child.wait()).await;
    }
}

fn temporary() -> Outcome<TempDir> {
    tempfile::Builder::new()
        .prefix("agentdrome-cordis-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(env::temp_dir().canonicalize().map_err(|_| unavailable())?)
        .map_err(|_| unavailable())
}

#[derive(Clone)]
pub(super) struct Runtime {
    pub home: PathBuf,
    pub resources: PathBuf,
    pub node: Option<PathBuf>,
    pub search: OsString,
}

pub(super) struct Snapshot {
    pub files: TempDir,
    pub data: PathBuf,
}

impl Runtime {
    async fn detect(&self) -> Outcome<(PathBuf, String)> {
        let node = node_path(self.node.as_deref(), &self.search)?;
        let work = temporary()?;
        let mut child = command(&node, work.path())
            .arg("--version")
            .spawn()
            .map_err(|_| missing())?;
        let mut bytes = Vec::new();
        let mut pipe = child.stdout.take().ok_or_else(missing)?.take(128);
        let status = match timeout(Duration::from_secs(5), async {
            pipe.read_to_end(&mut bytes).await?;
            child.wait().await
        })
        .await
        {
            Ok(Ok(status)) => status,
            result => {
                terminate(&mut child).await;
                return Err(if result.is_err() {
                    deadline()
                } else {
                    missing()
                });
            }
        };
        let value = std::str::from_utf8(&bytes).map_err(|_| version())?.trim();
        let parts: Vec<_> = value.split('.').collect();
        if !status.success()
            || bytes.len() == 128
            || parts.len() != 3
            || parts[0] != "v24"
            || parts[1..].iter().any(|v| v.parse::<u32>().is_err())
        {
            return Err(version());
        }
        Ok((node, value.to_owned()))
    }

    pub async fn probe(&self) -> Outcome<String> {
        let source = self.resources.clone();
        tokio::task::spawn_blocking(move || snapshot(&source, None))
            .await
            .map_err(|_| unavailable())??;
        Ok(self.detect().await?.1)
    }

    pub async fn prepare(&self, plugin: &CordisPlugin) -> Outcome<(Command, Snapshot)> {
        let source = self.resources.clone();
        let entry = plugin.entry.clone();
        let hash = plugin.sha256.clone();
        let files = tokio::task::spawn_blocking(move || {
            let files = temporary()?;
            snapshot(&source, Some(files.path()))?;
            let mismatch =
                || Fault::new("cordis_entry_invalid", "Restore the approved script entry.");
            if entry.canonicalize().map_err(|_| mismatch())? != entry {
                return Err(mismatch());
            }
            let data = read(&entry).map_err(|_| mismatch())?;
            if hex::encode(digest(&SHA256, &data)) != hash {
                return Err(mismatch());
            }
            copy_verified(&files.path().join("plugin.mjs"), &data)?;
            Ok(files)
        })
        .await
        .map_err(|_| unavailable())??;
        let (node, _) = self.detect().await?;
        let home = self.home.clone();
        let id = plugin.id.clone();
        let prepared = tokio::task::spawn_blocking(move || -> Outcome<Snapshot> {
            let dir = home.join("cordis");
            let data = dir.join(id);
            for path in [&home, &dir, &data] {
                private_dir(path).map_err(|_| unavailable())?;
            }
            Ok(Snapshot { files, data })
        })
        .await
        .map_err(|_| unavailable())??;
        let mut cmd = command(&node, &prepared.data);
        cmd.arg(prepared.files.path().join("bootstrap.mjs"))
            .stdin(Stdio::piped());
        Ok((cmd, prepared))
    }
}
