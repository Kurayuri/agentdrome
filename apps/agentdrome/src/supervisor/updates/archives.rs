//! Every archive has a separate key, outside both the release and home.
//! Browse by operation ID. Restore only to a new, private directory.
use super::model::Backup;
use crate::cli::{
    recovery::supervised,
    rollout::release::{sha256, trusted_dir},
};
use agentdrome_core::private_dir;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) struct Archives {
    data: PathBuf,
    keys: PathBuf,
}

const ENTRY_BYTES: u64 = 8192;
const MARGIN: u64 = 32 * 1024 * 1024;

pub(super) fn backup_space(home: &Path) -> Result<u64> {
    size(home, &mut 0, 0)?
        .checked_mul(2)
        .and_then(|bytes| bytes.checked_add(MARGIN))
        .context("oversized backup")
}

// Restore publishes a single staged directory by rename. The encrypted file
// already exists. Use its recorded plaintext size, not today's live home.
pub(super) fn restore_space(saved: &Backup, directories: u64) -> Result<u64> {
    saved
        .files
        .checked_add(directories)
        .and_then(|entries| entries.checked_mul(ENTRY_BYTES))
        .and_then(|overhead| overhead.checked_add(saved.bytes))
        .and_then(|bytes| bytes.checked_add(MARGIN))
        .context("oversized restore")
}

fn size(dir: &Path, count: &mut usize, depth: usize) -> Result<u64> {
    ensure!(depth < 64, "deep home");
    let mut bytes = 0u64;
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        let meta = path.symlink_metadata()?;
        *count += 1;
        ensure!(
            *count <= 200_000 && (meta.is_file() || meta.is_dir()),
            "unsupported backup source"
        );
        let amount = if meta.is_dir() {
            size(&path, count, depth + 1)?
        } else {
            meta.len()
        };
        bytes = bytes
            .checked_add(amount)
            .and_then(|v| v.checked_add(ENTRY_BYTES))
            .context("oversized backup")?;
    }
    Ok(bytes)
}

fn describe(id: Uuid, value: &Value) -> Result<Backup> {
    Ok(Backup {
        id,
        bytes: value["bytes"].as_u64().context("missing size")?,
        files: value["files"].as_u64().context("missing file count")?,
        sha256: value["sha256"]
            .as_str()
            .context("missing archive digest")?
            .into(),
    })
}

impl Archives {
    pub fn new(home: &Path) -> Result<Self> {
        let owner = PathBuf::from(env::var_os("HOME").context("missing account home")?);
        let id = sha256(home.as_os_str().as_encoded_bytes());
        let data = owner.join(".local/share/agentdrome-backups").join(&id);
        let keys = owner.join(".config/agentdrome-backup-keys").join(&id);
        for path in [&data, &keys] {
            ensure!(
                path.is_absolute() && !path.starts_with(home) && !home.starts_with(path),
                "unsafe backup directory"
            );
            trusted_dir(
                path.ancestors()
                    .find(|p| p.exists())
                    .context("missing backup owner")?,
            )?;
        }
        Ok(Self { data, keys })
    }

    pub fn available(&self) -> Result<u64> {
        let parent = self
            .data
            .ancestors()
            .find(|p| p.exists())
            .context("missing backup disk")?;
        let stats = rustix::fs::statvfs(parent)?;
        Ok(stats.f_bavail.saturating_mul(stats.f_frsize))
    }

    fn slots(&self, id: Uuid) -> (PathBuf, PathBuf) {
        (
            self.data.join(format!("{id}.backup")),
            self.keys.join(format!("{id}.key")),
        )
    }

    pub fn backup(&self, home: &Path, id: Uuid) -> Result<Backup> {
        private_dir(&self.data)?;
        private_dir(&self.keys)?;
        let (archive, key) = self.slots(id);
        let saved = describe(id, &supervised::backup(home, &archive, &key)?)?;
        self.verify(home, &saved)?;
        Ok(saved)
    }

    pub fn verify(&self, home: &Path, saved: &Backup) -> Result<u64> {
        let (archive, key) = self.slots(saved.id);
        let snapshot = supervised::verify(home, &archive, &key)?;
        let actual = describe(saved.id, &snapshot)?;
        ensure!(&actual == saved, "archive changed");
        snapshot["directories"]
            .as_u64()
            .context("missing directory count")
    }

    pub fn restore(&self, home: &Path, selected: &Backup, id: Uuid, node: &str) -> Result<()> {
        self.extract(
            home,
            selected,
            &self.data.join(format!("restore-{id}")),
            node,
        )
    }

    pub fn trial(&self, home: &Path, selected: &Backup, node: &str) -> Result<tempfile::TempDir> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("probe-{}-", selected.id))
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.data)?;
        private_dir(dir.path())?;
        self.extract(home, selected, &dir.path().join("home"), node)?;
        Ok(dir)
    }

    /// SIGKILL skips TempDir::drop. Clean only an operation's private
    /// trial snapshot, never a published restore or an encrypted archive.
    pub fn discard_trial(&self, id: Uuid) -> Result<()> {
        if !self.data.try_exists()? {
            return Ok(());
        }
        let prefix = format!("probe-{id}-");
        for entry in fs::read_dir(&self.data)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(suffix) = name.to_str().and_then(|s| s.strip_prefix(&prefix)) else {
                continue;
            };
            if suffix.len() == 6
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                && entry.file_type()?.is_dir()
            {
                trusted_dir(&entry.path())?;
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    fn extract(
        &self,
        home: &Path,
        selected: &Backup,
        destination: &Path,
        node: &str,
    ) -> Result<()> {
        // Existing journal rows only include file count. Recheck with the
        // full authenticated directory count before creating any contents.
        let directories = self.verify(home, selected)?;
        ensure!(
            self.available()? >= restore_space(selected, directories)?,
            "insufficient restore space"
        );
        let (archive, key) = self.slots(selected.id);
        supervised::restore(home, &archive, &key, destination, node)
    }
}
