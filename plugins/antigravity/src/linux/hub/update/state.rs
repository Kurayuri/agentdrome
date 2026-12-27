//! Plugin-private receipts. Before the first managed update the native
//! launcher still selects its highest compatible semver directory. Once
//! pinned, a missing or changed binary must never trigger a fallback.
use super::{
    Hub, artifact,
    feed::Candidate,
    install::{self, Release},
};
use agentdrome_platform::files::{atomic_json, read_owned};
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{fs::File, path::Path};

const CANDIDATE: &str = "hub-candidate.json";
const SELECTION: &str = "hub-selection.json";

fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match path.symlink_metadata() {
        Ok(_) => Ok(Some(serde_json::from_slice(&read_owned(path, 64 * 1024)?)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn candidate(hub: &Hub) -> Result<Option<Candidate>> {
    let item = load::<Candidate>(&hub.state.join(CANDIDATE))?;
    if let Some(v) = &item {
        v.validate()?;
    }
    Ok(item)
}

pub(super) fn cache(hub: &Hub, candidate: &Candidate) -> Result<()> {
    candidate.validate()?;
    atomic_json(&hub.state.join(CANDIDATE), candidate)
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    folder: String,
    pub size: u64,
    pub sha256: String,
    pub receipt: Option<Candidate>,
}

pub(crate) fn folder_version(folder: &str) -> Option<Version> {
    if let Some(managed) = folder.strip_prefix("agentdrome-") {
        let version = managed.split('-').next()?;
        return Version::parse(version).ok();
    }
    Version::parse(
        folder
            .strip_suffix("-x64")
            .or_else(|| folder.strip_suffix("-arm64"))
            .unwrap_or(folder),
    )
    .ok()
}

impl Pin {
    fn capture(root: &Path, release: &Release, adopting: bool) -> Result<Self> {
        let folder = release
            .binary
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .context("invalid release directory")?
            .to_owned();
        // Keep native startup compatible with the original launcher's install
        // locations. A local binary can become a rollback target only if it
        // also meets the stricter ownership and directory rules.
        let file = if adopting {
            artifact::file(root, &folder)?
        } else {
            File::open(&release.binary)?
        };
        let pin = Self {
            folder,
            size: file.metadata()?.len(),
            sha256: artifact::digest(file)?,
            receipt: None,
        };
        ensure!(pin.version()? == release.version, "ambiguous release");
        Ok(pin)
    }

    pub fn downloaded(candidate: Candidate, sha256: String) -> Self {
        Self {
            folder: candidate.directory(),
            size: candidate.size,
            sha256,
            receipt: Some(candidate),
        }
    }

    pub fn version(&self) -> Result<Version> {
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid local receipt"
        );
        if let Some(metadata) = &self.receipt {
            ensure!(
                metadata.directory() == self.folder && metadata.size == self.size,
                "invalid release path"
            );
            metadata.validate()
        } else {
            ensure!(
                !self.folder.starts_with("agentdrome-") && self.folder.len() <= 255,
                "invalid native release"
            );
            folder_version(&self.folder).context("invalid native version")
        }
    }

    fn open(&self, root: &Path) -> Result<File> {
        self.version()?;
        let file = artifact::file(root, &self.folder)?;
        ensure!(
            file.metadata()?.len() == self.size,
            "installed size mismatch"
        );
        Ok(file)
    }

    pub fn sha_matches(&self, root: &Path) -> bool {
        self.open(root)
            .and_then(artifact::digest)
            .is_ok_and(|seen| seen == self.sha256)
    }

    pub fn describe(&self) -> Result<Value> {
        let version = self.version()?;
        let public = format!(
            "{}.{}.{}{}",
            version.major,
            version.minor,
            version.patch,
            if version.pre.is_empty() {
                ""
            } else {
                "-prerelease"
            }
        );
        Ok(
            json!({"version":public,"size":self.size,"sha256":self.sha256,
            "source":if self.receipt.is_some(){"verified_download"}else{"prior_local"},
            "receipt":self.receipt}),
        )
    }

    fn release(&self, root: &Path, verify: bool) -> Result<Release> {
        let file = self.open(root)?;
        if verify {
            ensure!(
                artifact::digest(file)? == self.sha256,
                "installed SHA-256 mismatch"
            );
        }
        Ok(Release {
            version: self.version()?,
            binary: root.join("bin").join(&self.folder).join("language_server"),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub current: Pin,
    pub previous: Option<Pin>,
}

impl Selection {
    pub fn read(hub: &Hub) -> Result<Option<Self>> {
        let saved = load::<Self>(&hub.state.join(SELECTION))?;
        if let Some(s) = &saved {
            s.current.version()?;
            if let Some(previous) = &s.previous {
                previous.version()?;
            }
        }
        Ok(saved)
    }
    pub fn save(&self, hub: &Hub) -> Result<()> {
        self.current.version()?;
        if let Some(previous) = &self.previous {
            previous.version()?;
        }
        atomic_json(&hub.state.join(SELECTION), self)
    }
}

pub(super) fn selected(hub: &Hub, verify: bool) -> Result<Option<Release>> {
    if let Some(s) = Selection::read(hub)? {
        return s.current.release(&hub.root, verify).map(Some);
    }
    install::latest(&hub.root)
}

pub(super) fn current(hub: &Hub, adopting: bool) -> Result<(Option<Pin>, Option<Pin>, bool)> {
    if let Some(s) = Selection::read(hub)? {
        return Ok((Some(s.current), s.previous, true));
    }
    Ok((
        install::latest(&hub.root)?
            .as_ref()
            .map(|r| Pin::capture(&hub.root, r, adopting))
            .transpose()?,
        None,
        false,
    ))
}
