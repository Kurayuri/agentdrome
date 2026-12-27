//! Static Linux package review. A candidate owns exactly the checked bytes.
//! Reading one grants no authority, performs no discovery and starts no code.
mod directory;
mod entry;
mod manifest;
#[cfg(test)]
mod tests;
mod wire;

use agentdrome_contracts::{Fault, Manifest, Outcome};
pub(crate) use directory::PackageSeal;
use manifest::Inventory;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const ROOT: &str = "manifest.json";
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_COMPONENTS: usize = 32;
pub const MAX_RESOURCES: usize = 256;
pub(crate) const MAX_PAGE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub format: u16,
    pub id: String,
    pub version: String,
    pub minimum_host: String,
    pub components: Vec<Component>,
    #[serde(default)]
    pub navigation: Vec<PackageNavigation>,
    pub resources: Vec<PackageResource>,
}

impl PackageManifest {
    pub(crate) fn check_registration(&self) -> Outcome<()> {
        Inventory::check(self).map(drop)
    }

    pub(crate) fn capture(&self, home: &std::fs::File, relative: &str) -> Outcome<PackageSeal> {
        PackageSeal::capture(home, relative, &Inventory::check(self)?)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub runtime: PackageRuntime,
    pub entry: String,
    pub manifest: Manifest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageRuntime {
    ProcessV1,
    Cordis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageResource {
    pub path: String,
    pub sha256: String,
}

impl PackageResource {
    /// Check one already-declared page without rereading native executables
    /// on every form or notification. Installed files are never followed.
    pub(crate) fn check_page(&self, root: &std::fs::File, relative: &str) -> Outcome<()> {
        let dir = directory::Source::below(root, relative)?;
        let data = dir.file(&self.path, MAX_PAGE_BYTES as u64)?;
        if data.is_empty()
            || std::str::from_utf8(&data).is_err()
            || hex::encode(Sha256::digest(&data)) != self.sha256
        {
            return Err(mismatch());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageNavigation {
    pub plugin: String,
    pub capability: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default)]
    pub queries: Vec<String>,
}

/// Determined by the authenticated host. Never deserialized from page input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackagePageAccess {
    Read,
    ReadWrite,
}

/// The client can only echo a published target. No path, dependency or
/// executable is selectable through this description.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackagePageTarget {
    pub plugin: String,
    pub capability: String,
    pub app: String,
    pub instance: String,
    pub generation: String,
}

fn invalid(message: &'static str) -> Fault {
    Fault::new("invalid_request", message)
}

fn limit() -> Fault {
    Fault::new("size_limit", "Package exceeds the review limits")
}

fn mismatch() -> Fault {
    Fault::new("conflict", "Package contents differ from the declaration")
}

/// The private inventory prevents callers from substituting bytes or editing
/// an approved declaration between preview and staging.
pub struct PackageCandidate {
    manifest: PackageManifest,
    inventory: Inventory,
    files: BTreeMap<String, Vec<u8>>,
    sha256: String,
    size: u64,
}

impl PackageCandidate {
    /// Synchronous local I/O. Hosts with an async executor should run this on
    /// their blocking I/O pool. No source path is retained for later use.
    pub fn read(root: &Path) -> Outcome<Self> {
        Self::from_directory(directory::Source::open(root)?, false)
    }

    /// A stopped recovery copy may only be accessible through its pinned
    /// directory handle. Do not turn that handle into a /proc path.
    pub(crate) fn read_installed_at(root: &std::fs::File, relative: &str) -> Outcome<Self> {
        Self::from_directory(directory::Source::below(root, relative)?, true)
    }

    fn from_directory(dir: directory::Source, installed: bool) -> Outcome<Self> {
        let raw = dir.file(ROOT, MAX_MANIFEST_BYTES)?;
        let (manifest, inventory) = Self::inspect(&raw)?;
        let files = dir.collect(raw, &manifest, &inventory, installed)?;
        Self::verify(manifest, inventory, files)
    }

    /// Upload callers must reject duplicate wire paths before inserting them
    /// in the map. Include the original bytes of manifest.json.
    pub fn from_files(files: BTreeMap<String, Vec<u8>>) -> Outcome<Self> {
        if files.len() > MAX_RESOURCES + 1 {
            return Err(limit());
        }
        let raw = files.get(ROOT).ok_or_else(mismatch)?;
        let (manifest, inventory) = Self::inspect(raw)?;
        Self::verify(manifest, inventory, files)
    }

    fn inspect(raw: &[u8]) -> Outcome<(PackageManifest, Inventory)> {
        if raw.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(limit());
        }
        let manifest = wire::parse(raw)?;
        let inventory = Inventory::check(&manifest)?;
        Ok((manifest, inventory))
    }

    fn verify(
        manifest: PackageManifest,
        inventory: Inventory,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Outcome<Self> {
        if files.len() != manifest.resources.len() + 1 {
            return Err(mismatch());
        }
        let size = files.values().try_fold(0u64, |sum, bytes| {
            sum.checked_add(bytes.len() as u64)
                .filter(|&total| total <= MAX_PACKAGE_BYTES)
                .ok_or_else(limit)
        })?;
        let declared: BTreeMap<_, _> = manifest
            .resources
            .iter()
            .map(|r| (r.path.as_str(), r.sha256.as_str()))
            .collect();
        // Domain-separated, sorted, length-prefixed inventory. The root is
        // hashed as supplied, including whitespace and ordering of the wire.
        let mut digest = Sha256::new();
        digest.update(b"agentdrome-package\0v1\0");
        for (name, bytes) in &files {
            let hash = Sha256::digest(bytes);
            if name != ROOT
                && declared.get(name.as_str()).copied() != Some(hex::encode(hash).as_str())
            {
                return Err(mismatch());
            }
            digest.update((name.len() as u64).to_be_bytes());
            digest.update(name.as_bytes());
            digest.update((bytes.len() as u64).to_be_bytes());
            digest.update(hash);
        }
        entry::check(&manifest, &files)?;
        Ok(Self {
            manifest,
            inventory,
            files,
            size,
            sha256: hex::encode(digest.finalize()),
        })
    }

    pub fn manifest(&self) -> &PackageManifest {
        &self.manifest
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Only files in the resource list. The root declaration is separate.
    pub fn resource(&self, path: &str) -> Option<&[u8]> {
        if path == ROOT {
            return None;
        }
        self.files.get(path).map(Vec::as_slice)
    }

    /// Create a fresh private staging directory and write the checked bytes.
    /// Never merges into a prior version. The caller owns publication.
    pub fn write_to(&self, new_root: &Path) -> Outcome<()> {
        directory::stage(self, new_root)
    }
}
