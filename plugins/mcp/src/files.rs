//! Linux-only paths chosen by the host. No user-supplied path is opened.
//! Use directory handles and no-follow resolution for reads and publication.
use crate::catalog::{Program, Target};
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags, RenameFlags, ResolveFlags},
    io::Errno,
    process::geteuid,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{File, Metadata},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub const LIMIT: usize = 2 * 1024 * 1024;
const FILE_ERROR: &str = "配置文件不安全、无法读取或已发生变化，请检查本机文件后重新预演";
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOCTTY);
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS;

pub fn digest(value: impl Serialize) -> String {
    // All callers use bounded, infallibly serializable data structures.
    hex::encode(Sha256::digest(
        serde_json::to_vec(&value).expect("serializable snapshot"),
    ))
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some()
        && !path.components().any(|c| c == Component::ParentDir)
        && path
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
}

fn trusted(meta: &Metadata, system: bool) -> bool {
    (meta.uid() == geteuid().as_raw() || system && meta.uid() == 0)
        && meta.mode() & 0o022 == 0
        // Replacing a file through its directory must respect read-only intent.
        && (system || meta.mode() & 0o200 != 0)
}

fn directory(path: &Path, system: bool) -> Result<File> {
    ensure!(absolute(path), FILE_ERROR);
    let dir = File::from(fs::openat2(
        fs::CWD,
        path,
        DIRECTORY,
        Mode::empty(),
        NO_LINKS,
    )?);
    ensure!(trusted(&dir.metadata()?, system), FILE_ERROR);
    Ok(dir)
}

fn leaf(parent: &File, name: &str, create: bool) -> Result<Option<File>> {
    let open = || fs::openat2(parent, name, DIRECTORY, Mode::empty(), NO_LINKS);
    let dir = match open() {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) if create => {
            fs::mkdirat(parent, name, Mode::RWXU)?;
            parent.sync_all()?;
            File::from(open()?)
        }
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(trusted(&dir.metadata()?, false), FILE_ERROR);
    Ok(Some(dir))
}

#[derive(Clone)]
pub struct Location {
    root: PathBuf,
    subdir: Option<&'static str>,
    name: &'static str,
}

impl Location {
    pub fn native(target: Target) -> Result<Self> {
        let (primary, secondary, default) = match target {
            Target::Codex => ("AGENTDROME_CODEX_HOME", "CODEX_HOME", ".codex"),
            Target::Agy => ("AGENTDROME_AGY_HOME", "GEMINI_CLI_HOME", ".gemini"),
        };
        let root = env::var_os(primary)
            .or_else(|| env::var_os(secondary))
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(default)))
            .context("缺少本机客户端配置目录")?;
        Self::at(root, target)
    }

    pub fn at(root: PathBuf, target: Target) -> Result<Self> {
        ensure!(absolute(&root), "客户端配置目录必须为本机绝对路径");
        let (subdir, name) = match target {
            Target::Codex => (None, "config.toml"),
            Target::Agy => (Some("config"), "mcp_config.json"),
        };
        Ok(Self { root, subdir, name })
    }

    pub fn catalog(root: &Path, write: bool) -> Result<(File, Self)> {
        let lock = directory(root, false).context("无法访问 MCP 私有目录")?;
        if write {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        }
        .context("MCP 目录忙，请稍后重试")?;
        Ok((
            lock,
            Self {
                root: root.into(),
                subdir: None,
                name: "catalog.json",
            },
        ))
    }

    pub fn key(&self) -> String {
        digest((&self.root, self.subdir, self.name))
    }

    fn dir(&self, create: bool) -> Result<Option<File>> {
        let root = match directory(&self.root, false) {
            Ok(dir) => dir,
            Err(e) if e.downcast_ref::<Errno>() == Some(&Errno::NOENT) => {
                let parent = directory(self.root.parent().context(FILE_ERROR)?, false)?;
                let name = self
                    .root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .context(FILE_ERROR)?;
                let Some(dir) = leaf(&parent, name, create)? else {
                    return Ok(None);
                };
                dir
            }
            Err(e) => return Err(e),
        };
        if let Some(subdir) = self.subdir {
            leaf(&root, subdir, create)
        } else {
            Ok(Some(root))
        }
    }

    pub fn read(&self) -> Result<Snapshot> {
        (|| -> Result<Snapshot> {
            let dir = self.dir(false)?;
            let (text, stamp) = match dir.as_ref() {
                Some(dir) => read_at(dir, self.name)?,
                None => (None, None),
            };
            let parent = dir.as_ref().map(identity).transpose()?;
            Ok(Snapshot {
                location: self.clone(),
                parent,
                text,
                stamp,
            })
        })()
        .context(FILE_ERROR)
    }
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
struct Stamp {
    id: (u64, u64),
    modified: (i64, i64),
    mode: u32,
    len: u64,
}

impl From<Metadata> for Stamp {
    fn from(meta: Metadata) -> Self {
        Self {
            id: (meta.dev(), meta.ino()),
            modified: (meta.mtime(), meta.mtime_nsec()),
            mode: meta.mode(),
            len: meta.len(),
        }
    }
}

fn identity(dir: &File) -> Result<(u64, u64)> {
    let meta = dir.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

// Reject FIFOs/devices before opening for I/O. Recheck the same inode after open.
fn regular(dir: &File, name: &str, system: bool) -> Result<Option<File>> {
    let open = |flags| {
        fs::openat2(
            dir,
            name,
            flags,
            Mode::empty(),
            NO_LINKS.union(ResolveFlags::BENEATH),
        )
    };
    let probe = match open(OFlags::PATH | OFlags::CLOEXEC) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = probe.metadata()?;
    ensure!(
        meta.is_file() && trusted(&meta, system) && meta.nlink() == 1,
        FILE_ERROR
    );
    let file = File::from(open(READ)?);
    let actual = file.metadata()?;
    ensure!(
        actual.nlink() == 1 && trusted(&actual, system) && Stamp::from(meta) == Stamp::from(actual),
        FILE_ERROR
    );
    Ok(Some(file))
}

fn read_at(dir: &File, name: &str) -> Result<(Option<String>, Option<Stamp>)> {
    let Some(file) = regular(dir, name, false)? else {
        return Ok((None, None));
    };
    let stamp = Stamp::from(file.metadata()?);
    ensure!(
        stamp.len <= LIMIT as u64 && stamp.mode & 0o7111 == 0,
        FILE_ERROR
    );
    let mut text = String::new();
    (&file).take(LIMIT as u64 + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 == stamp.len && Stamp::from(file.metadata()?) == stamp,
        FILE_ERROR
    );
    Ok((Some(text), Some(stamp)))
}

pub struct Snapshot {
    location: Location,
    parent: Option<(u64, u64)>,
    pub text: Option<String>,
    stamp: Option<Stamp>,
}

impl Snapshot {
    pub fn key(&self) -> String {
        self.location.key()
    }

    pub fn fingerprint(&self) -> String {
        digest((self.key(), self.parent, &self.stamp, &self.text))
    }

    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.location.read()?.fingerprint() == self.fingerprint(),
            FILE_ERROR
        );
        Ok(())
    }

    pub fn replace(&self, next: &str) -> Result<Self> {
        self.publish(next).context(FILE_ERROR)
    }

    fn publish(&self, next: &str) -> Result<Self> {
        ensure!(next.len() <= LIMIT, FILE_ERROR);
        let dir = self.location.dir(true)?.context(FILE_ERROR)?;
        let parent = identity(&dir)?;
        ensure!(self.parent.is_none_or(|id| id == parent), FILE_ERROR);
        let name = self.location.name;
        let temp = format!(".agentdrome-mcp-{}.tmp", uuid::Uuid::new_v4().simple());
        let mut staged = File::from(fs::openat(
            &dir,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let mut cleanup = true;
        let result = (|| {
            staged.write_all(next.as_bytes())?;
            staged.sync_all()?;
            // A fresh read catches edits made while the preview was on screen.
            let before = self.location.read()?;
            ensure!(
                before.parent == Some(parent)
                    && before.stamp == self.stamp
                    && before.text == self.text,
                FILE_ERROR
            );
            if self.stamp.is_some() {
                // Check the actual file displaced by exchange, including edits
                // between the fresh read and rename. Never unlink a raced edit.
                fs::renameat_with(&dir, &temp, &dir, name, RenameFlags::EXCHANGE)?;
                cleanup = false;
                if !read_at(&dir, &temp)
                    .is_ok_and(|(text, stamp)| text == self.text && stamp == self.stamp)
                {
                    let current = regular(&dir, name, false)?
                        .as_ref()
                        .map(identity)
                        .transpose()?;
                    if current == Some(identity(&staged)?) {
                        fs::renameat_with(&dir, &temp, &dir, name, RenameFlags::EXCHANGE)?;
                        cleanup = true;
                    }
                    bail!(FILE_ERROR);
                }
                cleanup = true;
            } else {
                fs::renameat_with(&dir, &temp, &dir, name, RenameFlags::NOREPLACE)?;
                cleanup = false;
            }
            let after = self.location.read()?;
            ensure!(
                after.parent == Some(parent)
                    && after.text.as_deref() == Some(next)
                    && after.stamp.as_ref().map(|s| s.id) == Some(identity(&staged)?),
                FILE_ERROR
            );
            Ok(after)
        })();
        if cleanup {
            fs::unlinkat(&dir, &temp, AtFlags::empty())?;
        }
        dir.sync_all()?;
        result
    }
}

pub fn program(command: &str) -> Result<Program> {
    let path = env::var_os("PATH").context("未设置 PATH")?;
    find_program(command, env::split_paths(&path))
}

pub fn find_program(command: &str, dirs: impl Iterator<Item = PathBuf>) -> Result<Program> {
    ensure!(
        crate::catalog::valid_command(command),
        "请选择 MCP 专用程序名"
    );
    for path in dirs.filter(|p| absolute(p)) {
        let Ok(dir) = directory(&path, true) else {
            continue;
        };
        let Some(file) = regular(&dir, command, true)? else {
            continue;
        };
        let stamp = Stamp::from(file.metadata()?);
        ensure!(
            stamp.len > 0
                && stamp.len <= 128 * 1024 * 1024
                && stamp.mode & 0o7000 == 0
                && rustix::fs::accessat(&dir, command, fs::Access::EXEC_OK, AtFlags::EACCESS)
                    .is_ok(),
            FILE_ERROR
        );
        let mut hash = Sha256::new();
        let count = std::io::copy(&mut (&file).take(stamp.len + 1), &mut hash)?;
        ensure!(
            count == stamp.len && Stamp::from(file.metadata()?) == stamp,
            FILE_ERROR
        );
        let full = path.join(command);
        ensure!(full.as_os_str().len() <= 512, FILE_ERROR);
        return Ok(Program {
            path: full,
            sha256: hex::encode(hash.finalize()),
        });
    }
    bail!("未找到可信的本机 MCP 可执行文件")
}
