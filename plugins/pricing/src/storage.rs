//! Write in the owned directory only. Read-only calls never create a cache.
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    path::Path,
};
use tempfile::NamedTempFile;

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn lock(dir: &Path, call: &Call) -> Result<Option<File>> {
    if call.phase == Phase::Preview {
        return Ok(None);
    }
    ensure!(call.phase == Phase::Apply, "expected preview or apply");
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("rates.lock"))?;
    file.lock()?;
    Ok(Some(file))
}

pub fn confirmed(call: &Call, change: &Value) -> Result<bool> {
    if call.phase == Phase::Preview {
        return Ok(false);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(change),
        "price source changed, preview again"
    );
    Ok(true)
}

pub fn store(dir: &Path, file: &str, content: &impl Serialize) -> Result<()> {
    store_checked(dir, file, content, |_| Ok(()))
}

pub fn store_checked(
    dir: &Path,
    file: &str,
    content: &impl Serialize,
    verify: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let mut out = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(out.as_file_mut(), content)?;
    out.as_file().sync_all()?;
    verify(out.path())?;
    out.persist(dir.join(file))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[test]
fn failed_verification_does_not_replace_the_active_file() {
    let dir = tempfile::tempdir().unwrap();
    let active = dir.path().join("catalog.json");
    fs::write(&active, "original").unwrap();
    let result = store_checked(dir.path(), "catalog.json", &"unverified", |_| {
        anyhow::bail!("simulated read-back failure")
    });
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(active).unwrap(), "original");
}
