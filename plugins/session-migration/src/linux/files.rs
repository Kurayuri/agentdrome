//! Directory-relative operations. The RPC never names filesystem objects.
//! Native locations are read-only. Only a newly created private staging tree
//! accepts writes and publication never replaces an existing destination.
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, Dir, Mode, OFlags, RenameFlags, ResolveFlags},
    io::Errno,
    process::geteuid,
};
use std::{
    collections::BTreeSet,
    fs::{File, Metadata, Permissions},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, FileTypeExt, MetadataExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};

const LOCAL: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

#[derive(PartialEq, Eq, Clone, Copy)]
struct Stamp {
    identity: (u64, u64),
    change: (i64, i64),
    modified: (i64, i64),
    size: u64,
}

fn stamp(md: &Metadata) -> Result<Stamp> {
    ensure!(
        md.uid() == geteuid().as_raw() && (md.is_dir() || md.nlink() == 1),
        "文件归属或链接数不符"
    );
    Ok(Stamp {
        identity: (md.dev(), md.ino()),
        change: (md.ctime(), md.ctime_nsec()),
        modified: (md.mtime(), md.mtime_nsec()),
        size: md.len(),
    })
}

fn regular(md: &Metadata, private: bool) -> Result<Stamp> {
    ensure!(
        md.is_file() && (!private || md.mode() & 0o7777 == 0o600),
        "需要私有普通文件"
    );
    stamp(md)
}

fn part(name: &str) -> Result<&Path> {
    let path = Path::new(name);
    ensure!(
        matches!(path.components().next(), Some(Component::Normal(_))) && !name.contains('/'),
        "无效目录项"
    );
    Ok(path)
}

pub struct Root {
    dir: File,
    pub path: PathBuf,
    private: bool,
}

pub struct Held {
    file: File,
    name: String,
    stamp: Stamp,
}

impl Held {
    pub fn identity(&self) -> (u64, u64) {
        self.stamp.identity
    }

    pub fn prefix<const N: usize>(&self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.file.read_exact_at(&mut bytes, 0)?;
        Ok(bytes)
    }

    pub fn bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.stamp.size as usize + 1);
        (&self.file)
            .take(self.stamp.size + 1)
            .read_to_end(&mut out)?;
        ensure!(out.len() as u64 == self.stamp.size, "快照读取时发生变化");
        Ok(out)
    }

    // A same-length change inside one filesystem clock tick can leave both
    // timestamps unchanged. Recheck the actual bytes without a second copy.
    pub fn compare(&self, root: &Root, expected: &[u8]) -> Result<()> {
        ensure!(self.stamp.size == expected.len() as u64, "文件长度变化");
        let mut buf = [0u8; 64 * 1024];
        for (i, chunk) in expected.chunks(buf.len()).enumerate() {
            let offset = (i * buf.len()) as u64;
            let data = &mut buf[..chunk.len()];
            self.file.read_exact_at(data, offset)?;
            ensure!(data == chunk, "文件内容已变化");
        }
        self.check(root)
    }

    pub fn check(&self, root: &Root) -> Result<()> {
        ensure!(
            stamp(&self.file.metadata()?)? == self.stamp
                && stamp(&root.inspect(&self.name)?.metadata()?)? == self.stamp,
            "快照读取时发生变化"
        );
        Ok(())
    }
}

impl Root {
    pub fn identity(&self) -> Result<(u64, u64)> {
        Ok(stamp(&self.dir.metadata()?)?.identity)
    }

    pub fn open(path: &Path, private: bool) -> Result<Self> {
        ensure!(
            path.is_absolute()
                && path.file_name().is_some()
                && !path.components().any(|c| c == Component::ParentDir),
            "需要绝对目录"
        );
        let dir = File::from(fs::openat2(
            fs::CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        Self::from(dir, path.to_owned(), private)
    }
    fn from(dir: File, path: PathBuf, private: bool) -> Result<Self> {
        let md = dir.metadata()?;
        stamp(&md)?;
        ensure!(
            md.is_dir() && (!private || md.mode() & 0o7777 == 0o700),
            "私有目录权限不符"
        );
        Ok(Self { dir, path, private })
    }

    pub fn check(&self) -> Result<()> {
        let now = Self::open(&self.path, self.private)?;
        ensure!(now.identity()? == self.identity()?, "根目录已变化");
        Ok(())
    }

    pub fn lock(&self, exclusive: bool) -> Result<()> {
        if exclusive {
            self.dir.try_lock()?;
        } else {
            self.dir.try_lock_shared()?;
        }
        Ok(())
    }

    pub fn inspect(&self, path: &str) -> Result<File> {
        Ok(File::from(fs::openat2(
            &self.dir,
            Path::new(path),
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            LOCAL,
        )?))
    }

    pub fn exists(&self, path: &str) -> Result<bool> {
        match self.inspect(path) {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<Errno>() == Some(&Errno::NOENT) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn hold(&self, name: &str, max: u64) -> Result<Held> {
        let before = regular(&self.inspect(name)?.metadata()?, self.private)?;
        ensure!(before.size <= max, "文件超过迁移限制");
        let file = File::from(fs::openat2(
            &self.dir,
            Path::new(name),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
            LOCAL,
        )?);
        ensure!(
            regular(&file.metadata()?, self.private)? == before,
            "文件已变化"
        );
        if !self.private {
            file.try_lock_shared()?;
        }
        Ok(Held {
            file,
            stamp: before,
            name: name.to_owned(),
        })
    }

    pub fn socket(&self, name: &str) -> Result<File> {
        let socket = self.inspect(name)?;
        let md = socket.metadata()?;
        stamp(&md)?;
        ensure!(md.file_type().is_socket(), "无效的本机套接字");
        Ok(socket)
    }

    pub fn names(&self, max: usize) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_str()?;
            if matches!(name, "." | "..") {
                continue;
            }
            ensure!(names.len() < max, "目录项目过多");
            names.push(name.to_owned());
        }
        Ok(names)
    }

    pub fn child(&self, name: &str, create: bool) -> Result<Self> {
        ensure!(self.private, "禁止写原生目录");
        let path = part(name)?;
        if create && !self.exists(name)? {
            fs::mkdirat(&self.dir, path, Mode::RWXU)?;
            self.dir.sync_all()?;
        }
        let dir = File::from(fs::openat2(
            &self.dir,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            LOCAL,
        )?);
        Self::from(dir, self.path.join(path), true)
    }

    pub fn publish(&self, id: &str, build: impl FnOnce(&Root) -> Result<()>) -> Result<()> {
        ensure!(self.private && !self.exists(id)?, "目标已存在");
        let name = part(id)?;
        let temp = tempfile::Builder::new()
            .prefix(".session-stage-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))?;
        let tmp = temp
            .path()
            .file_name()
            .and_then(|v| v.to_str())
            .context("无临时目录")?;
        let stage = self.child(tmp, false)?;
        build(&stage)?;
        self.check()?;
        stage.check()?;
        stage.dir.sync_all()?;
        fs::renameat_with(&self.dir, tmp, &self.dir, name, RenameFlags::NOREPLACE)?;
        let _ = temp.keep();
        self.dir.sync_all()?;
        Ok(())
    }

    pub fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        ensure!(self.private, "禁止写原生目录");
        if let Some((dir, rest)) = path.split_once('/') {
            return self.child(dir, true)?.write(rest, data);
        }
        let mut f = File::from(fs::openat2(
            &self.dir,
            part(path)?,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
            LOCAL,
        )?);
        f.write_all(data)?;
        f.sync_all()?;
        self.dir.sync_all()?;
        Ok(())
    }

    pub fn verify_tree(&self, paths: &[String], allow_login: bool) -> Result<()> {
        let mut expected = BTreeSet::new();
        for path in paths {
            let mut remainder = path.as_str();
            expected.insert(remainder);
            while let Some((parent, _)) = remainder.rsplit_once('/') {
                expected.insert(parent);
                remainder = parent;
            }
        }
        self.verify_level("", &mut expected, allow_login)?;
        ensure!(expected.is_empty(), "缺少快照文件");
        self.check()
    }

    fn verify_level(
        &self,
        prefix: &str,
        expected: &mut BTreeSet<&str>,
        allow_login: bool,
    ) -> Result<()> {
        for name in self.names(expected.len() + 2)? {
            let path = format!("{prefix}{name}");
            let md = self.inspect(&name)?.metadata()?;
            if allow_login && matches!(path.as_str(), "codex/auth.json" | "codex/config.toml") {
                // User-supplied after restoration. Inspect type and ownership
                // only. Never open these objects for data or copy them.
                regular(&md, path == "codex/auth.json")?;
                ensure!(md.mode() & 0o7133 == 0, "额外配置的权限不符");
                continue;
            }
            ensure!(expected.remove(path.as_str()), "快照目录含额外文件");
            if md.is_dir() {
                self.child(&name, false)?.verify_level(
                    &format!("{path}/"),
                    expected,
                    allow_login,
                )?;
            } else {
                regular(&md, true)?;
            }
        }
        Ok(())
    }
}
