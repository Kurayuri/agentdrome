//! A release is immutable once published. A pre-existing path must match the
//! verified bytes; we never overwrite it, including a running old inode.
use super::{
    feed::{Candidate, MAX_BYTES, Source},
    install,
};
use anyhow::{Context, Result, ensure};
use crc::{CRC_32_ISCSI, Crc};
use rustix::{fs::OFlags, process::geteuid};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};
use tempfile::NamedTempFile;

const CRC: Crc<u32> = Crc::<u32>::new(&CRC_32_ISCSI);

pub(super) fn directory(path: &Path, create: bool) -> Result<()> {
    if create {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == geteuid().as_raw() && m.mode() & 0o022 == 0,
        "unsafe Hub directory"
    );
    Ok(())
}

fn copy(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    expected_crc: Option<u32>,
) -> Result<String> {
    ensure!(
        size > 0 && (expected_crc.is_none() || size <= MAX_BYTES),
        "invalid release size"
    );
    let mut sha = Sha256::new();
    let mut crc = CRC.digest();
    let mut buf = vec![0; 128 * 1024];
    let mut count = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        ensure!(count <= size, "oversized release");
        sha.update(&buf[..n]);
        if expected_crc.is_some() {
            crc.update(&buf[..n]);
        }
        output.write_all(&buf[..n])?;
    }
    ensure!(count == size, "truncated release");
    if let Some(expected) = expected_crc {
        ensure!(crc.finalize() == expected, "release CRC32C mismatch");
    }
    Ok(format!("{:x}", sha.finalize()))
}

pub(super) fn file(root: &Path, folder: &str) -> Result<File> {
    directory(root, false)?;
    let bin = root.join("bin");
    directory(&bin, false)?;
    let dir = bin.join(folder);
    directory(&dir, false)?;
    let exe = dir.join("language_server");
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(&exe)?;
    let data = handle.metadata()?;
    ensure!(
        data.is_file()
            && data.uid() == geteuid().as_raw()
            && data.mode() & 0o022 == 0
            && data.mode() & 0o100 != 0
            && data.len() <= MAX_BYTES
            && install::compatible(&exe)?,
        "unsafe or incompatible Hub executable"
    );
    Ok(handle)
}

pub(super) fn digest(file: File) -> Result<String> {
    let len = file.metadata()?.len();
    copy(file, std::io::sink(), len, None)
}

pub(super) struct Stage {
    temp: NamedTempFile,
    pub sha256: String,
}

impl Stage {
    pub fn download(root: &Path, candidate: &Candidate, source: &impl Source) -> Result<Self> {
        candidate.validate()?;
        directory(root, true)?;
        let bin = root.join("bin");
        directory(&bin, true)?;
        let mut temp = NamedTempFile::new_in(bin)?;
        let sha256 = copy(
            candidate.download(source)?,
            &mut temp,
            candidate.size,
            Some(candidate.checksum()?),
        )?;
        temp.as_file().sync_all()?;
        ensure!(
            install::compatible(temp.path())?,
            "wrong Hub architecture or malformed ELF"
        );
        Ok(Self { temp, sha256 })
    }

    pub fn publish(self, root: &Path, folder: &str) -> Result<()> {
        let bin = root.join("bin");
        directory(root, false)?;
        directory(&bin, false)?;
        let dir = bin.join(folder);
        directory(&dir, true)?;
        let target = dir.join("language_server");
        if target.symlink_metadata().is_err() {
            self.temp
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))?;
            self.temp.as_file().sync_all()?;
            self.temp
                .persist_noclobber(&target)
                .context("Hub release already present")?;
        }
        let saved = file(root, folder)?;
        ensure!(
            digest(saved)? == self.sha256,
            "published release does not match the download"
        );
        File::open(&dir)?.sync_all()?;
        File::open(&bin)?.sync_all()?;
        File::open(root)?.sync_all()?;
        Ok(())
    }
}
