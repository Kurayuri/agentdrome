//! Only process-owned files below a pinned directory descriptor are allowed.
//! Refuse links, including for an existing target or the backups directory.
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags},
    io::Errno,
    process::geteuid,
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};
use uuid::Uuid;

pub(super) struct Location {
    directory: Option<File>,
    filename: String,
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn directory(path: &Path, create: bool) -> Result<Option<File>> {
    ensure!(path.is_absolute(), "invalid plugin directory");
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut root = fs::open("/", flags, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::RootDir => continue,
            Component::Normal(name) => root = fs::openat(&root, name, flags, Mode::empty())?,
            _ => anyhow::bail!("invalid plugin directory"),
        }
    }
    if create {
        match fs::mkdirat(&root, "backups", Mode::from_raw_mode(0o700)) {
            Ok(()) => fs::fsync(&root)?,
            Err(Errno::EXIST) => (),
            Err(e) => return Err(e.into()),
        }
    }
    let directory = match fs::openat(&root, "backups", flags, Mode::empty()) {
        Ok(fd) => {
            let file = File::from(fd);
            let md = file.metadata()?;
            ensure!(
                md.is_dir() && md.uid() == geteuid().as_raw() && md.mode() & 0o077 == 0,
                "backups directory must be private"
            );
            Some(file)
        }
        Err(Errno::NOENT) if !create => None,
        Err(e) => return Err(e.into()),
    };
    Ok(directory)
}

pub(super) fn list(root: &Path, limit: usize, offset: usize) -> Result<Value> {
    let mut files = vec![];
    if let Some(dir) = directory(root, false)? {
        for entry in fs::Dir::read_from(&dir)? {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(name) = filename
                .to_str()
                .ok()
                .and_then(|f| f.strip_suffix(".jsonl"))
                .filter(|n| valid_name(n))
            else {
                continue;
            };
            let Ok(md) = fs::statat(&dir, filename, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            if fs::FileType::from_raw_mode(md.st_mode) == fs::FileType::RegularFile
                && md.st_nlink == 1
                && md.st_uid == geteuid().as_raw()
                && md.st_mode & 0o077 == 0
                && md.st_mode & 0o400 != 0
                && md.st_size > 0
                && md.st_mtime >= 0
            {
                files.push((Reverse(md.st_mtime), name.to_owned(), md.st_size));
            }
        }
    }
    files.sort_unstable();
    let has_more = files.len() > offset.saturating_add(limit);
    let items: Vec<_> = files.into_iter().skip(offset).take(limit)
        .map(|(Reverse(modified),name,bytes)| json!({"name":name,"bytes":bytes,"modified_at":modified}))
        .collect();
    Ok(json!({"items":items,"has_more":has_more}))
}

impl Location {
    pub fn open(root: &Path, name: &str, create: bool) -> Result<Self> {
        ensure!(
            valid_name(name),
            "use a backup name with 1..64 ASCII letters, digits, underscores or hyphens"
        );
        Ok(Self {
            directory: directory(root, create)?,
            filename: format!("{name}.jsonl"),
        })
    }

    pub fn require_absent(&self) -> Result<()> {
        if let Some(dir) = &self.directory {
            match fs::statat(dir, self.filename.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => (),
                Err(e) => return Err(e.into()),
                Ok(_) => anyhow::bail!("backup already exists, choose a new name"),
            }
        }
        Ok(())
    }

    pub fn read(&self) -> Result<File> {
        let dir = self.directory.as_ref().context("backup not found")?;
        let file = File::from(fs::openat(
            dir,
            self.filename.as_str(),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?);
        let md = file.metadata()?;
        ensure!(
            md.is_file()
                && md.nlink() == 1
                && md.uid() == geteuid().as_raw()
                && md.mode() & 0o077 == 0,
            "use a private regular backup owned by this user"
        );
        Ok(file)
    }

    /// The callback writes, syncs, and independently verifies this same file.
    /// Never replace an earlier successful backup, even after a race.
    pub fn publish(&self, verify: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
        let dir = self
            .directory
            .as_ref()
            .context("missing backups directory")?;
        let temp = format!(".{}.tmp", Uuid::new_v4());
        let mut file = File::from(fs::openat(
            dir,
            temp.as_str(),
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?);
        let result = (|| {
            verify(&mut file)?;
            #[cfg(target_os = "linux")]
            fs::renameat_with(
                dir,
                temp.as_str(),
                dir,
                self.filename.as_str(),
                fs::RenameFlags::NOREPLACE,
            )?;
            #[cfg(not(target_os = "linux"))]
            {
                fs::linkat(
                    dir,
                    temp.as_str(),
                    dir,
                    self.filename.as_str(),
                    AtFlags::empty(),
                )?;
                fs::unlinkat(dir, temp.as_str(), AtFlags::empty())?;
            }
            dir.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::unlinkat(dir, temp.as_str(), AtFlags::empty());
        }
        result
    }
}
