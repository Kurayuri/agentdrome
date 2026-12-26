//! Linux file access. No caller-supplied paths. The native log tree is always
//! opened read-only. Only the plugin's private directory has a publish method.
use crate::model::{MAX_BUNDLE, digest};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, Dir, Mode, OFlags, RenameFlags, ResolveFlags},
    io::Errno,
    process::geteuid,
};
use std::{
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

const LOCAL: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
const MAX_PRIVATE: u64 = MAX_BUNDLE as u64 + 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    identity: (u64, u64),
    change: (i64, i64),
    pub modified: i64,
    pub size: u64,
    dir: bool,
    mode: u32,
}

impl Stamp {
    fn read(f: &File) -> Result<Self> {
        let m = f.metadata()?;
        ensure!(
            m.uid() == geteuid().as_raw() && (m.is_dir() || m.is_file() && m.nlink() == 1),
            "目录或文件类型不受支持"
        );
        Ok(Self {
            identity: (m.dev(), m.ino()),
            change: (m.ctime(), m.ctime_nsec()),
            modified: m.mtime(),
            size: m.len(),
            dir: m.is_dir(),
            mode: m.mode() & 0o7777,
        })
    }
}

fn root(path: &Path) -> Result<File> {
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !path.components().any(|c| c == Component::ParentDir),
        "无效的本机目录"
    );
    let f = File::from(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    Stamp::read(&f)?;
    Ok(f)
}

fn optional<T>(value: Result<T>) -> Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.downcast_ref::<Errno>() == Some(&Errno::NOENT) => Ok(None),
        Err(e) => Err(e),
    }
}

fn inspect(base: &File, path: &Path) -> Result<Stamp> {
    // O_PATH rejects links, devices and FIFOs before attempting any I/O.
    let f = File::from(fs::openat2(
        base,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        LOCAL,
    )?);
    Stamp::read(&f)
}

fn open(base: &File, path: &Path, stamp: Stamp) -> Result<File> {
    let f = File::from(fs::openat2(
        base,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        LOCAL,
    )?);
    ensure!(Stamp::read(&f)? == stamp, "文件已变化");
    Ok(f)
}

pub fn valid_id(id: &str) -> bool {
    matches!(id.get(..2), Some("n-" | "i-"))
        && id.len() == 66
        && id[2..]
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub struct Source {
    pub id: String,
    pub stamp: Stamp,
    pub path: PathBuf,
}

#[derive(Default)]
pub struct Inventory {
    pub sources: Vec<Source>,
    pub skipped: usize,
    names: usize,
    count: usize,
}

impl Inventory {
    fn visit(&mut self, name: &Path) -> Result<()> {
        self.count += 1;
        self.names += name.as_os_str().len();
        ensure!(
            self.count <= 100_000 && self.names <= 32 * 1024 * 1024,
            "会话目录过大"
        );
        Ok(())
    }
}

pub struct Native {
    dir: File,
    base: PathBuf,
}

impl Native {
    pub fn at(base: PathBuf) -> Result<Option<Self>> {
        Ok(optional(root(&base))?.map(|dir| Self { dir, base }))
    }

    pub fn list(&self, out: &mut Inventory) -> Result<()> {
        for folder in ["sessions", "archived_sessions"] {
            let path = Path::new(folder);
            match optional(inspect(&self.dir, path)) {
                Ok(Some(stamp)) if stamp.dir => self.walk(path, stamp, 0, out)?,
                Ok(None) => {}
                _ => out.skipped += 1,
            }
        }
        Ok(())
    }

    fn walk(&self, path: &Path, stamp: Stamp, depth: usize, out: &mut Inventory) -> Result<()> {
        let dir = match open(&self.dir, path, stamp) {
            Ok(dir) if depth <= 8 => dir,
            _ => {
                out.skipped += 1;
                return Ok(());
            }
        };
        for entry in Dir::read_from(&dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                out.skipped += 1;
                continue;
            };
            if matches!(name, "." | "..") {
                continue;
            }
            let child = path.join(name);
            out.visit(&child)?;
            let Ok(stamp) = inspect(&self.dir, &child) else {
                out.skipped += 1;
                continue;
            };
            if stamp.dir {
                self.walk(&child, stamp, depth + 1, out)?;
            } else if name.starts_with("rollout-")
                && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
            {
                let id = format!(
                    "n-{}",
                    digest(self.base.join(&child).as_os_str().as_encoded_bytes())
                );
                out.sources.push(Source {
                    id,
                    stamp,
                    path: child,
                });
            }
        }
        Ok(())
    }

    pub fn read<T>(&self, file: &Source, parse: impl FnOnce(&File) -> Result<T>) -> Result<T> {
        let opened = open(&self.dir, &file.path, file.stamp)?;
        let value = parse(&opened)?;
        ensure!(
            Stamp::read(&opened)? == file.stamp && inspect(&self.dir, &file.path)? == file.stamp,
            "会话正在更新，请重试"
        );
        Ok(value)
    }
}

// A single directory lock serializes independent CLI and host invocations.
// There are no lock files, caches or plaintext indexes created by a query.
pub struct Private {
    dir: File,
    path: PathBuf,
}

impl Private {
    pub fn at(path: &Path, write: bool) -> Result<Self> {
        let dir = root(path)?;
        ensure!(Stamp::read(&dir)?.mode == 0o700, "阅读器目录须为私有目录");
        if write {
            dir.try_lock()?;
        } else {
            dir.try_lock_shared()?;
        }
        Ok(Self {
            dir,
            path: path.to_path_buf(),
        })
    }

    pub fn list(&self, out: &mut Inventory) -> Result<()> {
        for entry in Dir::read_from(&self.dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            let path = Path::new(name);
            out.visit(path)?;
            let Some(id) = name
                .strip_suffix(".json")
                .filter(|s| s.starts_with("i-") && valid_id(s))
            else {
                continue;
            };
            match self.stamp(path) {
                Ok(Some(stamp)) => out.sources.push(Source {
                    id: id.to_owned(),
                    stamp,
                    path: path.to_owned(),
                }),
                _ => out.skipped += 1,
            }
        }
        Ok(())
    }

    fn stamp(&self, path: &Path) -> Result<Option<Stamp>> {
        ensure!(
            path.components().count() == 1 && path.file_name().is_some(),
            "无效条目"
        );
        let stamp = optional(inspect(&self.dir, path))?;
        if let Some(s) = stamp {
            ensure!(
                !s.dir && s.mode == 0o600 && s.size <= MAX_PRIVATE,
                "私有文件状态异常"
            );
        }
        Ok(stamp)
    }

    pub fn read(&self, path: &Path) -> Result<Option<(Vec<u8>, Stamp)>> {
        let Some(stamp) = self.stamp(path)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        open(&self.dir, path, stamp)?
            .take(MAX_PRIVATE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == stamp.size && self.stamp(path)? == Some(stamp),
            "副本已变化"
        );
        Ok(Some((bytes, stamp)))
    }

    pub fn publish(&self, path: &Path, bytes: &[u8], expected: Option<Stamp>) -> Result<()> {
        ensure!(bytes.len() as u64 <= MAX_PRIVATE, "副本过大");
        let mut temp =
            tempfile::NamedTempFile::new_in(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let name = temp.path().file_name().context("无临时文件名")?;
        let parent = Stamp::read(&root(&self.path)?)?;
        ensure!(
            parent.mode == 0o700
                && parent.identity == Stamp::read(&self.dir)?.identity
                && self.stamp(path)? == expected
                && self.stamp(Path::new(name))? == Some(Stamp::read(temp.as_file())?),
            "目录或目标条目已变化"
        );
        let flags = if expected.is_none() {
            RenameFlags::NOREPLACE
        } else {
            RenameFlags::empty()
        };
        fs::renameat_with(&self.dir, name, &self.dir, path, flags)?;
        self.dir.sync_all()?;
        let (published, _) = self.read(path)?.context("无法回读")?;
        ensure!(published == bytes, "回读校验失败");
        Ok(())
    }
}
