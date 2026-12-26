//! The index names single files beside itself. Keep the directory and selected
//! file open, refuse links and inspect a descriptor before reading a byte.
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, Mode, OFlags, ResolveFlags},
    process::geteuid,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

const INDEX_LIMIT: u64 = 512 * 1024;
const PROGRAM_LIMIT: u64 = 128 * 1024 * 1024;
const UNTRUSTED: &str =
    "Expected local, user- or system-owned files without links or group/other write access";
const CHANGED: &str = "The source changed while reading it";
const LOCAL: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

fn trusted(meta: &Metadata) -> bool {
    (meta.uid() == 0 || meta.uid() == geteuid().as_raw()) && meta.mode() & 0o6022 == 0
}

fn stamp(meta: &Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

fn open(dir: &File, name: &str, limit: u64) -> Result<(File, Metadata)> {
    let at = |flags| fs::openat2(dir, name, flags, Mode::empty(), LOCAL);
    let probe = File::from(at(OFlags::PATH | OFlags::CLOEXEC)?);
    let expected = probe.metadata()?;
    ensure!(
        expected.is_file() && expected.nlink() == 1 && trusted(&expected),
        UNTRUSTED
    );
    ensure!(
        (1..=limit).contains(&expected.len()),
        "File is empty or too large"
    );
    let file = File::from(at(OFlags::RDONLY
        | OFlags::CLOEXEC
        | OFlags::NONBLOCK
        | OFlags::NOCTTY)?);
    ensure!(stamp(&expected) == stamp(&file.metadata()?), CHANGED);
    Ok((file, expected))
}

pub fn declaration(path: &Path) -> Result<(File, Vec<u8>)> {
    ensure!(
        path.is_absolute()
            && path
                .to_str()
                .is_some_and(|s| !s.chars().any(char::is_control))
            && !path.components().any(|c| c == Component::ParentDir),
        "Use a local index path without parent traversal"
    );
    let parent = path.parent().context("Missing index directory")?;
    let dir = File::from(
        fs::openat2(
            fs::CWD,
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .context(UNTRUSTED)?,
    );
    ensure!(trusted(&dir.metadata()?), UNTRUSTED);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing index file name")?;
    let (file, meta) =
        open(&dir, name, INDEX_LIMIT).context("Cannot read trusted index (maximum 512 KiB)")?;
    let mut bytes = Vec::new();
    (&file).take(meta.len() + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len() && stamp(&meta) == stamp(&file.metadata()?),
        CHANGED
    );
    Ok((dir, bytes))
}

pub fn program(dir: &File, name: &str) -> Result<(File, u64, String)> {
    ensure!(
        agentdrome_contracts::valid_id(name),
        "Choose a program beside the index"
    );
    let (mut file, meta) =
        open(dir, name, PROGRAM_LIMIT).context("Cannot read trusted program (maximum 128 MiB)")?;
    let mut hash = Sha256::new();
    let len = std::io::copy(&mut (&file).take(meta.len() + 1), &mut hash)?;
    ensure!(
        len == meta.len() && stamp(&meta) == stamp(&file.metadata()?),
        CHANGED
    );
    file.rewind()?;
    Ok((file, len, format!("{:x}", hash.finalize())))
}
