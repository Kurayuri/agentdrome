//! All native and catalog operations are relative to pinned directory handles.
//! Never traverse a symlink or replace a file on the strength of its name.
use anyhow::{Context as _, Result, bail, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags, RenameFlags},
    io::Errno,
    process::geteuid,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path},
};
use uuid::Uuid;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const CHANGED: &str = "文件或目录已变化，请核对此项并重新预览";

pub fn sha(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn fingerprint<T: Serialize>(value: &T) -> Result<String> {
    Ok(sha(serde_json::to_vec(value)?))
}

fn identity(metadata: &Metadata) -> String {
    sha(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub identity: String,
    pub sha256: String,
    pub mode: u32,
}

pub struct Blob {
    pub text: String,
    pub stamp: Stamp,
}

pub struct Dir(File);

fn component(name: &str) -> Result<()> {
    ensure!(
        !matches!(name, "" | "." | "..") && !name.contains(['/', '\0']),
        "目录项名称无效"
    );
    Ok(())
}

fn safety(md: &Metadata, private: bool) -> Result<()> {
    let forbidden = if private { 0o077 } else { 0o022 };
    ensure!(
        md.uid() == geteuid().as_raw() && md.mode() & forbidden == 0,
        "文件或目录的所有者或权限不符"
    );
    Ok(())
}

impl Dir {
    pub fn open(path: &Path, private: bool) -> Result<Self> {
        ensure!(
            path.is_absolute() && path.parent().is_some(),
            "必须使用绝对目录"
        );
        let mut handle = fs::open("/", DIRECTORY, Mode::empty())?;
        for part in path.components() {
            match part {
                Component::RootDir => continue,
                Component::Normal(name) => {
                    handle = fs::openat(&handle, name, DIRECTORY, Mode::empty())?
                }
                _ => bail!("资源目录不接受相对路径或父目录"),
            }
        }
        let dir = Self(File::from(handle));
        safety(&dir.0.metadata()?, private)?;
        Ok(dir)
    }

    pub fn duplicate(&self) -> Result<Self> {
        Ok(Self(self.0.try_clone()?))
    }

    pub fn lock(&self, exclusive: bool) -> Result<()> {
        if exclusive {
            self.0.try_lock()
        } else {
            self.0.try_lock_shared()
        }
        .context("另一个资源写入尚未完成，请稍后再试")
    }

    pub fn id(&self) -> Result<String> {
        Ok(identity(&self.0.metadata()?))
    }

    pub fn child(&self, name: &str, private: bool) -> Result<Option<Dir>> {
        component(name)?;
        let file = match fs::openat(&self.0, name, DIRECTORY, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        safety(&file.metadata()?, private)?;
        Ok(Some(Dir(file)))
    }

    pub fn mkdir(&self, name: &str) -> Result<Dir> {
        component(name)?;
        fs::mkdirat(&self.0, name, Mode::from_raw_mode(0o700))?;
        self.0.sync_all()?;
        self.child(name, true)?.context(CHANGED)
    }

    pub fn remove_empty(&self, name: &str, id: &str) -> Result<()> {
        let Some(dir) = self.child(name, false)? else {
            return Ok(());
        };
        ensure!(dir.id()? == id && dir.contains_only(&[])?, CHANGED);
        fs::unlinkat(&self.0, name, AtFlags::REMOVEDIR)?;
        self.0.sync_all()?;
        Ok(())
    }

    pub fn contains_only(&self, allowed: &[&str]) -> Result<bool> {
        for item in fs::Dir::read_from(&self.0)? {
            let entry = item?;
            let name = entry.file_name().to_str()?;
            if !matches!(name, "." | "..") && !allowed.contains(&name) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn read(&self, name: &str, limit: usize, private: bool) -> Result<Option<Blob>> {
        component(name)?;
        let stat = match fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile,
            "资源必须为普通文件，禁止链接或设备文件"
        );
        let file = File::from(fs::openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        let md = file.metadata()?;
        safety(&md, private)?;
        ensure!(
            md.is_file()
                && md.nlink() == 1
                && md.mode() & 0o7111 == 0
                && md.len() <= limit as u64
                && md.ino() == stat.st_ino
                && md.dev() == stat.st_dev,
            "资源不可执行，不得有额外硬链接，且大小不能超限"
        );
        let mut text = String::new();
        (&file).take(limit as u64 + 1).read_to_string(&mut text)?;
        let after = file.metadata()?;
        ensure!(
            text.len() as u64 == md.len()
                && text.len() <= limit
                && md.ctime() == after.ctime()
                && md.ctime_nsec() == after.ctime_nsec(),
            CHANGED
        );
        let stamp = Stamp {
            identity: identity(&md),
            sha256: sha(text.as_bytes()),
            mode: md.mode() & 0o777,
        };
        Ok(Some(Blob { text, stamp }))
    }

    pub fn stamp(&self, name: &str, limit: usize) -> Result<Option<Stamp>> {
        Ok(self.read(name, limit, false)?.map(|blob| blob.stamp))
    }

    pub fn create(&self, name: &str, text: &str, mode: u32) -> Result<Stamp> {
        component(name)?;
        ensure!(
            mode & !0o644 == 0 && mode & 0o600 == 0o600,
            "目标文件不可写"
        );
        let mut file = File::from(fs::openat(
            &self.0,
            name,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_raw_mode(0o600),
        )?);
        file.write_all(text.as_bytes())?;
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        self.0.sync_all()?;
        let stamp = self.stamp(name, text.len())?.context(CHANGED)?;
        ensure!(
            stamp.identity == identity(&file.metadata()?)
                && stamp.sha256 == sha(text)
                && stamp.mode == mode,
            CHANGED
        );
        Ok(stamp)
    }

    pub fn move_new(&self, from: &str, to: &str) -> Result<()> {
        component(from)?;
        component(to)?;
        fs::renameat_with(&self.0, from, &self.0, to, RenameFlags::NOREPLACE)?;
        self.0.sync_all()?;
        Ok(())
    }

    pub fn exchange(&self, left: &str, right: &str) -> Result<()> {
        component(left)?;
        component(right)?;
        fs::renameat_with(&self.0, left, &self.0, right, RenameFlags::EXCHANGE)?;
        self.0.sync_all()?;
        Ok(())
    }

    pub fn unlink(&self, name: &str, expected: &Stamp, limit: usize) -> Result<()> {
        ensure!(self.stamp(name, limit)?.as_ref() == Some(expected), CHANGED);
        fs::unlinkat(&self.0, name, AtFlags::empty())?;
        self.0.sync_all()?;
        Ok(())
    }

    /// The catalog lives in a private, exclusively locked directory.
    pub fn replace(
        &self,
        name: &str,
        expected: Option<&Stamp>,
        text: &str,
        limit: usize,
    ) -> Result<Stamp> {
        ensure!(text.len() <= limit, "资源目录超出容量");
        let temp = format!(".{}.tmp", Uuid::new_v4());
        let staged = self.create(&temp, text, 0o600)?;
        ensure!(self.stamp(name, limit)?.as_ref() == expected, CHANGED);
        if let Some(old) = expected {
            self.exchange(name, &temp)?;
            if self.stamp(&temp, limit)?.as_ref() != Some(old) {
                self.exchange(name, &temp)?;
                bail!(CHANGED);
            }
            self.unlink(&temp, old, limit)?;
        } else {
            self.move_new(&temp, name)?;
        }
        ensure!(self.stamp(name, limit)?.as_ref() == Some(&staged), CHANGED);
        Ok(staged)
    }
}
