//! Resolve every component without following links. Keep directory handles
//! open across checks, staging and no-replace publication.
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags, RenameFlags, ResolveFlags},
    io::Errno,
    process::geteuid,
};
use std::{
    fs::{File, Permissions},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};

const LOCAL: ResolveFlags = ResolveFlags::NO_SYMLINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

pub(super) fn absolute(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    ensure!(
        path.file_name().is_some() && !path.components().any(|c| c == Component::ParentDir),
        "请选择明确的本机路径，不能使用上级路径或文件系统根目录"
    );
    Ok(path)
}

pub(super) fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub(super) fn directory(path: &Path) -> Result<File> {
    let dir = File::from(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    Stamp::read(&dir)?.private()?;
    Ok(dir)
}

pub(super) fn open(root: &File, path: &Path, dir: bool) -> Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    if dir {
        flags |= OFlags::DIRECTORY;
    }
    let file = File::from(fs::openat2(root, path, flags, Mode::empty(), LOCAL)?);
    ensure!(Stamp::read(&file)?.dir == dir, "文件类型已变化");
    Ok(file)
}

pub(super) fn inspect(root: &File, path: &Path) -> Result<Stamp> {
    // O_PATH checks a FIFO or device without opening it for I/O.
    let file = File::from(fs::openat2(
        root,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        LOCAL,
    )?);
    Stamp::read(&file)
}

pub(super) fn create(root: &File, path: &Path) -> Result<File> {
    Ok(File::from(fs::openat2(
        root,
        path,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
        LOCAL,
    )?))
}

pub(super) fn mkdir(root: &File, path: &Path) -> Result<File> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = parent.map(|p| open(root, p, true)).transpose()?;
    fs::mkdirat(
        dir.as_ref().unwrap_or(root),
        path.file_name().context("目录名缺失")?,
        Mode::RWXU,
    )?;
    open(root, path, true)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct Stamp {
    pub identity: (u64, u64),
    changed: (i64, i64),
    modified: (i64, i64),
    pub dir: bool,
    pub mode: u32,
    pub size: u64,
}

impl Stamp {
    pub fn read(file: &File) -> Result<Self> {
        let md = file.metadata()?;
        ensure!(
            md.uid() == geteuid().as_raw() && (md.is_dir() || md.is_file() && md.nlink() == 1),
            "仅支持当前用户的目录和无硬链接的普通文件"
        );
        ensure!(md.mode() & 0o7000 == 0, "不支持特殊权限位");
        Ok(Self {
            identity: (md.dev(), md.ino()),
            changed: (md.ctime(), md.ctime_nsec()),
            modified: (md.mtime(), md.mtime_nsec()),
            dir: md.is_dir(),
            mode: md.mode() & 0o777,
            size: md.len(),
        })
    }

    fn private(self) -> Result<()> {
        ensure!(
            self.mode & 0o077 == 0,
            "目录和外部文件须为当前用户私有（0700 / 0600）"
        );
        Ok(())
    }

    pub fn check(self, file: &File) -> Result<()> {
        ensure!(
            self == Self::read(file)?,
            "文件已发生变化，请停机后重新预演"
        );
        Ok(())
    }
}

pub(super) struct Home {
    pub root: File,
    path: PathBuf,
    lock: File,
}

impl Home {
    pub fn stopped(path: &Path) -> Result<Option<Self>> {
        // Recovery must also work after the old disk was lost. An existing
        // installation, however, must have an identifiable host lock.
        let root = match directory(path) {
            Ok(dir) => dir,
            Err(e) if e.downcast_ref::<Errno>() == Some(&Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e),
        };
        let before = inspect(&root, Path::new("host.lock")).context("缺少有效的本机运行锁")?;
        let lock = open(&root, Path::new("host.lock"), false)?;
        before.check(&lock)?;
        lock.try_lock()
            .context("请先停止此目录的服务及其他写入者")?;
        Ok(Some(Self {
            root,
            path: path.to_owned(),
            lock,
        }))
    }

    pub fn check(&self) -> Result<()> {
        let root = directory(&self.path)?;
        ensure!(
            Stamp::read(&root)?.identity == Stamp::read(&self.root)?.identity
                && inspect(&root, Path::new("host.lock"))? == Stamp::read(&self.lock)?,
            "节点目录或运行锁已变化"
        );
        Ok(())
    }
}

pub(super) struct Slot {
    dir: File,
    pub path: PathBuf,
}

/// Track only directories created by this extraction. A read-only directory
/// needs owner write permission again if validation fails before publication.
pub(super) struct Stage {
    pub root: File,
    dirs: Vec<StagedDirectory>,
}

struct StagedDirectory {
    path: PathBuf,
    identity: (u64, u64),
    mode: u32,
}

impl StagedDirectory {
    fn open(&self, root: &File) -> Result<File> {
        let dir = open(root, &self.path, true)?;
        ensure!(
            Stamp::read(&dir)?.identity == self.identity,
            "临时子目录已变化"
        );
        Ok(dir)
    }
}

impl Stage {
    pub fn mkdir(&mut self, path: &Path, mode: u32) -> Result<()> {
        let dir = mkdir(&self.root, path)?;
        self.dirs.push(StagedDirectory {
            path: path.to_owned(),
            identity: Stamp::read(&dir)?.identity,
            mode,
        });
        Ok(())
    }

    pub fn finish(&self) -> Result<()> {
        for entry in self.dirs.iter().rev() {
            let dir = entry.open(&self.root)?;
            dir.set_permissions(Permissions::from_mode(entry.mode))?;
            dir.sync_all()?;
        }
        self.root.sync_all()?;
        Ok(())
    }

    fn prepare_cleanup(&self, parent: &File, name: &Path) -> Result<()> {
        ensure!(
            inspect(parent, name)?.identity == Stamp::read(&self.root)?.identity,
            "临时根目录已变化"
        );
        for entry in &self.dirs {
            let dir = entry.open(&self.root)?;
            if entry.mode & 0o200 == 0 {
                dir.set_permissions(Permissions::from_mode(0o700))?;
            }
        }
        Ok(())
    }
}

impl Slot {
    pub fn new(path: &Path) -> Result<Self> {
        let path = absolute(path)?;
        let dir = directory(path.parent().unwrap())
            .context("请选择已存在的私有父目录，路径不能包含链接")?;
        Ok(Self { dir, path })
    }

    fn name(&self) -> &Path {
        Path::new(self.path.file_name().unwrap())
    }

    pub fn parent_id(&self) -> Result<(u64, u64)> {
        Ok(Stamp::read(&self.dir)?.identity)
    }

    pub fn check(&self) -> Result<()> {
        let now = directory(self.path.parent().unwrap())?;
        ensure!(
            Stamp::read(&now)?.identity == Stamp::read(&self.dir)?.identity,
            "父目录已变化"
        );
        Ok(())
    }

    pub fn vacant(&self) -> Result<()> {
        self.check()?;
        ensure!(
            matches!(
                fs::statat(&self.dir, self.name(), AtFlags::SYMLINK_NOFOLLOW),
                Err(Errno::NOENT)
            ),
            "目标必须完全不存在，不能覆盖已有文件或目录"
        );
        Ok(())
    }

    pub fn reader(&self) -> Result<(File, Stamp)> {
        self.check()?;
        let stamp = inspect(&self.dir, self.name())?;
        stamp.private()?;
        let file = open(&self.dir, self.name(), false)?;
        stamp.check(&file)?;
        Ok((file, stamp))
    }

    pub fn unchanged(&self, stamp: Stamp) -> Result<()> {
        self.check()?;
        ensure!(inspect(&self.dir, self.name())? == stamp, "输入文件已变化");
        Ok(())
    }

    pub fn temp(&self) -> Result<tempfile::NamedTempFile> {
        Ok(tempfile::NamedTempFile::new_in(fd_path(&self.dir))?)
    }

    pub fn with_stage<T>(&self, prepare: impl FnOnce(&Path, &mut Stage) -> Result<T>) -> Result<T> {
        let temp = tempfile::Builder::new()
            .prefix(".agentdrome-recovery-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(fd_path(&self.dir))?;
        let name = Path::new(temp.path().file_name().context("没有临时目录")?);
        let path = self.path.with_file_name(name);
        let root = open(&self.dir, name, true)?;
        Stamp::read(&root)?.private()?;
        let mut stage = Stage {
            root,
            dirs: Vec::new(),
        };
        let result = prepare(&path, &mut stage).and_then(|value| {
            self.rename(temp.path(), &stage.root)?;
            Ok(value)
        });
        match result {
            Ok(value) => {
                // Once renamed, even an fsync error must leave the published
                // directory and its permissions alone.
                let _ = temp.keep();
                self.dir.sync_all()?;
                Ok(value)
            }
            Err(error) => {
                if let Err(cleanup) = stage.prepare_cleanup(&self.dir, name) {
                    let _ = temp.keep();
                    return Err(
                        error.context(format!("无法安全清理临时目录 {path:?}（{cleanup}）"))
                    );
                }
                temp.close()
                    .with_context(|| format!("请检查未清理的临时目录 {path:?}"))?;
                Err(error)
            }
        }
    }

    pub fn publish(&self, temp: &Path, file: &File) -> Result<()> {
        self.rename(temp, file)?;
        self.dir.sync_all()?;
        Ok(())
    }

    fn rename(&self, temp: &Path, file: &File) -> Result<()> {
        self.vacant()?;
        let name = temp.file_name().context("没有临时文件")?;
        ensure!(
            inspect(&self.dir, Path::new(name))? == Stamp::read(file)?,
            "临时文件已变化"
        );
        file.sync_all()?;
        fs::renameat_with(
            &self.dir,
            name,
            &self.dir,
            self.name(),
            RenameFlags::NOREPLACE,
        )
        .context("无法原子发布，不覆盖已有目标")?;
        Ok(())
    }
}
