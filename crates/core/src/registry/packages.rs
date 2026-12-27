//! Directory packages change the distribution unit, not the identity of a
//! service. Every capability, grant and binding remains plugin-scoped.
mod archive;
mod membership;
mod pages;
mod plan;
mod publication;
mod registration;
#[cfg(test)]
mod tests;

use super::{Program, Registry, Settings, bad};
use crate::{
    CordisPlugin, Store, internal_error,
    package::{Component, PackageCandidate, PackageManifest, PackageRuntime, PackageSeal},
};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Record {
    active: Release,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<Release>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Release {
    sha256: String,
    manifest: PackageManifest,
}

#[derive(Clone)]
pub enum PackageChange {
    Install(Arc<PackageCandidate>),
    Rollback(String),
    Uninstall(String),
}

/// Detached preview. It owns the input bytes and does not borrow a registry
/// guard. Dropping a preview has no effects on disk or on the live graph.
pub(crate) struct PackagePlan {
    pub report: Value,
    pub drain: Vec<String>,
    home: PathBuf,
    id: String,
    input: Option<Arc<PackageCandidate>>,
    pub(super) draft: Registry,
    settings: [u8; 32],
    original: Option<Record>,
    rollback: bool,
}

fn stamp(settings: &Settings) -> Outcome<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(serde_json::to_vec(settings).map_err(internal_error)?).into())
}

pub(crate) struct PreparedPackage {
    plan: PackagePlan,
    seals: Vec<PackageSeal>,
}

pub(crate) struct SealedPackage(PreparedPackage);

impl PreparedPackage {
    pub(crate) fn candidate(&self) -> &Registry {
        &self.plan.draft
    }
}

fn changed() -> Fault {
    Fault::new(
        "conflict",
        "The package or its registration changed. Preview again.",
    )
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Release {
    fn from(candidate: &PackageCandidate) -> Self {
        Self {
            sha256: candidate.sha256().to_owned(),
            manifest: candidate.manifest().clone(),
        }
    }

    fn component(&self, id: &str) -> Option<&Component> {
        self.manifest
            .components
            .iter()
            .find(|c| c.manifest.id == id)
    }

    fn digest(&self, member: &Component) -> Outcome<&str> {
        self.manifest
            .resources
            .iter()
            .find(|r| r.path == member.entry)
            .map(|r| r.sha256.as_str())
            .filter(|s| hash(s))
            .ok_or_else(changed)
    }

    fn path(&self, home: &Path) -> Outcome<PathBuf> {
        if !hash(&self.sha256) {
            return Err(changed());
        }
        Ok(home.join("packages").join(&self.sha256))
    }

    // Called only on a checked manifest. Invalid archives are quarantined
    // without ever substituting installed/<hash> or trying legacy discovery.
    fn program(&self, home: &Path, member: &Component, intact: bool) -> Outcome<Program> {
        let (entry, sha256) = if intact {
            (
                self.path(home)?.join(&member.entry),
                self.digest(member)?.to_owned(),
            )
        } else {
            (PathBuf::new(), String::new())
        };
        Ok(match member.runtime {
            PackageRuntime::ProcessV1 => Program::ProcessV1 { exe: entry, sha256 },
            PackageRuntime::Cordis => Program::Cordis(CordisPlugin {
                id: member.manifest.id.clone(),
                entry,
                sha256,
            }),
        })
    }
}

impl Registry {
    pub(crate) fn package_owner(&self, id: &str) -> Option<&str> {
        self.config
            .packages
            .iter()
            .find_map(|(owner, record)| record.active.component(id).map(|_| owner.as_str()))
    }

    pub(crate) fn package_list(&self) -> Value {
        let packages: Vec<_> = self
            .config
            .packages
            .iter()
            .map(|(id, record)| {
                let mut item = json!(record);
                item["id"] = json!(id);
                item
            })
            .collect();
        json!({"packages":packages})
    }

    pub(super) async fn package_programs(
        &self,
        store: &Store,
    ) -> Outcome<BTreeMap<String, Program>> {
        if self.config.packages.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.config.package_members()?;
        let releases = self
            .config
            .packages
            .values()
            .map(|r| r.active.clone())
            .collect::<Vec<_>>();
        let home = store.home().to_owned();
        tokio::task::spawn_blocking(move || {
            let mut programs = BTreeMap::new();
            for active in releases {
                let intact = active.read(&home).is_ok();
                for member in &active.manifest.components {
                    programs.insert(
                        member.manifest.id.clone(),
                        active.program(&home, member, intact)?,
                    );
                }
            }
            Ok(programs)
        })
        .await
        .map_err(internal_error)?
    }
}
