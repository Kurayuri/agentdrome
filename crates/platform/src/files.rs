//! Apply file changes only within plugin-owned directories.
use anyhow::{Context, Result, ensure};
use rustix::{fs::OFlags, process::geteuid};
use serde::Serialize;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub fn home() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME not defined")?);
    ensure!(home.is_absolute(), "HOME must be absolute");
    Ok(home)
}

pub fn read_owned(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.uid() == geteuid().as_raw(),
        "unexpected type or owner"
    );
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() <= max_bytes, "file too large");
    Ok(buf)
}

/// Called one component at a time, starting at a trusted plugin directory.
pub fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let metadata = path.symlink_metadata()?;
    ensure!(
        metadata.is_dir() && metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o077 == 0,
        "insecure profile directory"
    );
    Ok(())
}

pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("missing parent directory")?;
    let mut file = NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_state_rejects_links() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("state");
        atomic_json(&file, &"one").unwrap();
        atomic_json(&file, &"two").unwrap();
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(read_owned(&file, 2).is_err());
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(read_owned(&link, 16).is_err());
        assert!(ensure_private_dir(&link).is_err());
    }
}
