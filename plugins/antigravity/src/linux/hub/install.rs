use agentdrome_platform::{command::executable, files::read_owned, process::Process};
use anyhow::{Context as _, Result, ensure};
use semver::Version;
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub struct Release {
    pub binary: PathBuf,
    pub version: Version,
}

pub fn latest(root: &Path) -> Result<Option<Release>> {
    let bin = root.join("bin");
    if !bin.try_exists()? {
        return Ok(None);
    }
    let bin = bin.canonicalize()?;
    let mut candidates = vec![];
    for entry in fs::read_dir(&bin)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let raw = name
            .strip_suffix("-x64")
            .or_else(|| name.strip_suffix("-arm64"))
            .unwrap_or(&name);
        let Ok(version) = Version::parse(raw) else {
            continue;
        };
        let path = entry.path().join("language_server");
        if executable(&path).as_ref() != Some(&path) {
            continue;
        }
        if compatible(&path).unwrap_or(false) {
            candidates.push(Release {
                binary: path,
                version,
            });
        }
    }
    Ok(candidates
        .into_iter()
        .max_by(|a, b| (&a.version, &a.binary).cmp(&(&b.version, &b.binary))))
}

/// Reject truncated downloads and wrong-architecture executables before stopping
/// a working instance. Inspect program headers without loading the full binary.
pub(super) fn compatible(path: &Path) -> Result<bool> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut head = [0u8; 64];
    file.read_exact(&mut head)?;
    let machine = if cfg!(target_arch = "x86_64") {
        62
    } else if cfg!(target_arch = "aarch64") {
        183
    } else {
        return Ok(false);
    };
    if &head[..7] != b"\x7fELF\x02\x01\x01"
        || !matches!(u16::from_le_bytes([head[16], head[17]]), 2 | 3)
        || u16::from_le_bytes([head[18], head[19]]) != machine
        || u16::from_le_bytes([head[54], head[55]]) != 56
    {
        return Ok(false);
    }
    let count = u16::from_le_bytes([head[56], head[57]]);
    let offset = u64::from_le_bytes(head[32..40].try_into()?);
    if !(1..=1024).contains(&count) || len.saturating_sub(offset) < u64::from(count) * 56 {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut executable = false;
    for _ in 0..count {
        let mut item = [0u8; 56];
        file.read_exact(&mut item)?;
        if u32::from_le_bytes(item[0..4].try_into()?) != 1 {
            continue;
        }
        let offset = u64::from_le_bytes(item[8..16].try_into()?);
        let size = u64::from_le_bytes(item[32..40].try_into()?);
        if offset > len || size > len - offset {
            return Ok(false);
        }
        executable |= size > 0 && item[4] & 1 != 0;
    }
    Ok(executable)
}

pub fn hostname() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/hostname")?
        .trim()
        .to_owned())
}

/// Match the installer lock used by Antigravity's SSH bootstrap.
pub struct InstallLock {
    dir: PathBuf,
    record: String,
}

impl InstallLock {
    pub fn acquire(root: &Path) -> Result<Self> {
        let process = Process::inspect(std::process::id())?;
        let record = format!("{} {} {}\n", hostname()?, process.pid, process.start);
        let dir = root.join("install.lock.d");
        ensure!(root.is_dir(), "install the Antigravity SSH Hub first");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .context("Hub is busy or installation directory is unavailable")?;
        if let Err(e) = fs::write(dir.join("pid"), &record) {
            let _ = fs::remove_dir(&dir);
            return Err(e.into());
        }
        Ok(Self { dir, record })
    }
}

impl Drop for InstallLock {
    fn drop(&mut self) {
        let record = self.dir.join("pid");
        if read_owned(&record, 1024).is_ok_and(|v| v == self.record.as_bytes()) {
            let _ = fs::remove_file(record);
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_order_and_truncated_downloads() {
        let root = tempfile::tempdir().unwrap();
        for version in ["1.10.1", "1.9.9", "1.10.1-beta", "1.12.0"] {
            let path = root.path().join("bin").join(version);
            fs::create_dir_all(&path).unwrap();
            let bin = path.join("language_server");
            fs::copy("/bin/true", &bin).unwrap();
            if version == "1.12.0" {
                File::options()
                    .write(true)
                    .open(bin)
                    .unwrap()
                    .set_len(64)
                    .unwrap();
            }
        }
        assert_eq!(
            latest(root.path()).unwrap().unwrap().version,
            Version::new(1, 10, 1)
        );
    }
    #[test]
    fn install_lock_never_breaks_another_owner() {
        let root = tempfile::tempdir().unwrap();
        let lock = InstallLock::acquire(root.path()).unwrap();
        assert!(InstallLock::acquire(root.path()).is_err());
        fs::write(lock.dir.join("pid"), "another owner").unwrap();
        drop(lock);
        assert!(root.path().join("install.lock.d").is_dir());
    }
}
