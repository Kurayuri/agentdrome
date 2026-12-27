//! A deployment fixes its release root and Ed25519 trust anchor. The signed
//! catalog pins a version and a digest of SHA256SUMS for every release.
//! Only the independently pinned key can add a distribution to this list.
use crate::cli::rollout::release::{Release, is_digest, sha256, trusted_dir};
use agentdrome_contracts::valid_id;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Build {
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub platform: String,
    pub manager: u16,
    pub data: u16,
}

pub(crate) fn version(value: &str) -> Result<[u32; 3]> {
    let mut parts = value.split('.');
    let mut numbers = [0; 3];
    for slot in &mut numbers {
        let text = parts.next().context("invalid release version")?;
        *slot = text.parse()?;
        ensure!(slot.to_string() == text, "non-canonical release version");
    }
    ensure!(parts.next().is_none(), "invalid release version");
    Ok(numbers)
}

impl Build {
    pub fn compatible(&self) -> bool {
        cfg!(target_arch = "x86_64")
            && self.platform == "linux-x86_64"
            && self.manager == 1
            && self.data == 1
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: u16,
    releases: Vec<Build>,
}

pub(super) struct Catalog {
    pub root: PathBuf,
    pub key_id: String,
    pub revision: String,
    pub builds: Vec<Build>,
}

fn control(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.mode() & 0o6022 == 0
            && (meta.uid() == rustix::process::geteuid().as_raw() || meta.uid() == 0)
            && meta.len() <= limit,
        "unsafe catalog file"
    );
    Ok(fs::read(path)?)
}

fn verified(index: &[u8], signature: &[u8], key: &[u8]) -> Result<Vec<Build>> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(index, signature)
        .map_err(|_| anyhow::anyhow!("invalid catalog signature"))?;
    let index: Index = serde_json::from_slice(index)?;
    ensure!(
        index.format == 1 && (1..=24).contains(&index.releases.len()),
        "unsupported catalog"
    );
    let mut ids = BTreeSet::new();
    let mut digests = BTreeSet::new();
    for release in &index.releases {
        version(&release.version)?;
        ensure!(
            valid_id(&release.id)
                && valid_id(&release.platform)
                && is_digest(&release.sha256)
                && ids.insert(&release.id)
                && digests.insert(&release.sha256),
            "ambiguous catalog"
        );
    }
    Ok(index.releases)
}

impl Catalog {
    pub fn load() -> Result<Self> {
        let root =
            PathBuf::from(env::var_os("AGENTDROME_RELEASES").context("no release directory")?);
        trusted_dir(&root)?;
        let key = STANDARD.decode(env::var("AGENTDROME_RELEASE_KEY")?)?;
        let index = control(&root.join("catalog-v1.json"), 128 * 1024)?;
        let signature = control(&root.join("catalog-v1.sig"), 64)?;
        let builds = verified(&index, &signature, &key)?;
        Ok(Self {
            root,
            key_id: sha256(key),
            revision: sha256(index),
            builds,
        })
    }

    pub fn get(&self, id: &str) -> Result<&Build> {
        self.builds
            .iter()
            .find(|b| b.id == id)
            .context("unknown release")
    }

    pub fn base(&self) -> Result<&Build> {
        let exe = env::current_exe()?;
        let release = self
            .builds
            .iter()
            .find(|b| self.root.join(&b.id).join("agentdrome") == exe)
            .context("standalone build")?;
        ensure!(
            release.version == env!("CARGO_PKG_VERSION") && release.compatible(),
            "unrecognized manager version"
        );
        let live = fs::metadata("/proc/self/exe")?;
        let installed = exe.symlink_metadata()?;
        ensure!(
            installed.is_file() && live.dev() == installed.dev() && live.ino() == installed.ino(),
            "manager no longer matches installation"
        );
        Ok(release)
    }

    pub fn verify(&self, build: &Build) -> Result<PathBuf> {
        ensure!(
            build.compatible() && self.get(&build.id)? == build,
            "unsupported or changed release"
        );
        let dir = self.root.join(&build.id);
        Release {
            dir: dir.clone(),
            sha256: build.sha256.clone(),
            version: Some(build.version.clone()),
        }
        .verify()?;
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn signed_catalog_is_exact_unambiguous_and_requires_a_pinned_key() -> Result<()> {
        let owner = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let other = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let build = Build {
            id: "candidate".into(),
            version: "0.3.1".into(),
            platform: "linux-x86_64".into(),
            sha256: sha256(b"fixture"),
            manager: 1,
            data: 1,
        };
        let sign = |builds: &[Build]| {
            let bytes =
                serde_json::to_vec(&serde_json::json!({"format":1,"releases":builds})).unwrap();
            let sig = owner.sign(&bytes);
            (bytes, sig)
        };
        let (mut bytes, sig) = sign(std::slice::from_ref(&build));
        let key = owner.public_key().as_ref();
        assert_eq!(
            verified(&bytes, sig.as_ref(), key)?,
            std::slice::from_ref(&build)
        );
        assert!(verified(&bytes, sig.as_ref(), other.public_key().as_ref()).is_err());
        bytes.push(b' ');
        assert!(verified(&bytes, sig.as_ref(), key).is_err());
        let (bytes, sig) = sign(&[build.clone(), build.clone()]);
        assert!(verified(&bytes, sig.as_ref(), key).is_err());
        let (bytes, sig) = sign(&[Build {
            id: "../outside".into(),
            ..build
        }]);
        assert!(verified(&bytes, sig.as_ref(), key).is_err());
        for bad in ["0.3", "00.3.1", "0.3.-1", "0.3.1-pre", "0.3.1.4"] {
            assert!(version(bad).is_err());
        }
        Ok(())
    }
}
