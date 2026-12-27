//! Verify a complete offline distribution, without invoking anything in it.
mod builtins;
#[cfg(test)]
mod fixture;
mod runtime;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(crate) fn sha256(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}

pub(super) fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

// A sticky ancestor such as /tmp may contain a private per-user directory.
// A writable release root, symlinked parent or untrusted owner is never OK.
pub(crate) fn trusted_dir(dir: &Path) -> Result<()> {
    let owner = uid()?;
    ensure!(
        dir.is_absolute() && dir.canonicalize()? == dir,
        "expected a canonical directory without symlinks"
    );
    // In an unprivileged user namespace even / and /tmp may have a
    // remapped uid. Never extend this exception to the deployment itself.
    let root = fs::metadata("/")?.uid();
    let mut private = false;
    for item in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = item.symlink_metadata()?;
        let system = item != dir
            && meta.uid() == root
            && item.parent().is_none_or(|parent| parent == Path::new("/"));
        ensure!(
            meta.is_dir()
                && (meta.uid() == owner || meta.uid() == 0 || system)
                && (meta.mode() & 0o022 == 0
                    || item != dir && (private || meta.mode() & 0o1000 != 0)),
            "unsafe directory owner or permissions"
        );
        private |= meta.mode() & 0o077 == 0;
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Release {
    pub dir: PathBuf,
    pub sha256: String,
    pub version: Option<String>,
}

impl Release {
    pub fn executable(&self) -> PathBuf {
        self.dir.join("agentdrome")
    }

    pub fn manifest(dir: &Path) -> Result<Vec<u8>> {
        trusted_dir(dir)?;
        let owner = uid()?;
        let sums = dir.join("SHA256SUMS");
        let meta = sums.symlink_metadata()?;
        ensure!(
            regular(&meta, owner) && meta.len() <= 4 * 1024 * 1024,
            "unsafe or oversized SHA256SUMS"
        );
        Ok(fs::read(sums)?)
    }

    pub fn verify(&self) -> Result<()> {
        self.verify_enabled(&BTreeSet::new())
    }

    pub(super) fn verify_enabled(&self, enabled: &BTreeSet<String>) -> Result<()> {
        let bytes = Self::manifest(&self.dir)?;
        ensure!(
            sha256(&bytes) == self.sha256,
            "SHA256SUMS does not match the trusted digest"
        );
        let manifest = parse(std::str::from_utf8(&bytes)?)?;
        ensure!(
            !manifest.contains_key("runtime"),
            "expected a runtime directory"
        );
        let resources: BTreeMap<_, _> = manifest
            .iter()
            .filter_map(|(name, hash)| name.strip_prefix("runtime/").map(|path| (path, *hash)))
            .collect();
        let mut pending = manifest.clone();
        let mut marker = None;
        verify_tree(&self.dir, &self.dir, &mut pending, uid()?, 0, &mut marker)?;
        ensure!(pending.is_empty(), "missing distribution files");
        builtins::verify(
            self.version.as_deref(),
            &manifest,
            marker.as_deref(),
            enabled,
        )?;
        // Linked handlers were introduced after Cordis. A development
        // version string (or an old journal) cannot make this a legacy tree.
        ensure!(
            marker.is_none() || !resources.is_empty(),
            "release with linked builtins is missing the Cordis runtime"
        );
        runtime::verify(&self.dir, self.version.as_deref(), resources)
    }
}

fn parse(text: &str) -> Result<BTreeMap<&str, &str>> {
    let entries = checksums(text)?;
    ensure!(
        entries.contains_key("agentdrome") && entries.contains_key("web/index.html"),
        "expected a distribution with the host and Web UI"
    );
    Ok(entries)
}

fn checksums(text: &str) -> Result<BTreeMap<&str, &str>> {
    let mut entries = BTreeMap::new();
    for line in text.split_terminator('\n') {
        let (sum, name) = line
            .split_once("  ")
            .context("expected SHA256SUMS entries")?;
        ensure!(
            is_digest(sum)
                && name != "SHA256SUMS"
                && !name.chars().any(|c| c.is_control() || c == '\\')
                && name.split('/').all(|c| !matches!(c, "" | "." | ".."))
                && entries.insert(name, sum).is_none(),
            "invalid or duplicate SHA256SUMS entry"
        );
    }
    Ok(entries)
}

fn regular(meta: &fs::Metadata, owner: u32) -> bool {
    meta.is_file()
        && meta.nlink() == 1
        && (meta.uid() == owner || meta.uid() == 0)
        && meta.mode() & 0o6022 == 0
}

fn verify_tree(
    base: &Path,
    dir: &Path,
    entries: &mut BTreeMap<&str, &str>,
    owner: u32,
    depth: usize,
    marker: &mut Option<Vec<u8>>,
) -> Result<()> {
    ensure!(depth < 64, "distribution directory is too deep");
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path
            .strip_prefix(base)?
            .to_str()
            .context("non-UTF-8 filename")?;
        if name == "SHA256SUMS" {
            continue;
        }
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            ensure!(name != builtins::FILE, "expected a builtin inventory file");
            if name == "runtime" || name.starts_with("runtime/") {
                let prefix = format!("{name}/");
                ensure!(
                    entries.keys().any(|path| path.starts_with(&prefix)),
                    "unlisted runtime directory"
                );
            }
            ensure!(
                (meta.uid() == owner || meta.uid() == 0) && meta.mode() & 0o022 == 0,
                "unsafe distribution directory"
            );
            verify_tree(base, &path, entries, owner, depth + 1, marker)?;
            continue;
        }
        ensure!(regular(&meta, owner), "unsafe distribution file");
        let expected = entries.remove(name).context("unlisted distribution file")?;
        // Parse exactly the bytes covered by this file's digest. Never
        // reopen a sidecar or treat it as an executable plugin.
        let mut capture = if name == builtins::FILE {
            ensure!(
                meta.mode() & 0o111 == 0 && meta.len() <= builtins::LIMIT,
                "unsafe or oversized builtin inventory"
            );
            Some(marker.insert(Vec::new()))
        } else {
            None
        };
        if capture.is_none()
            && depth == 0
            && (name == "agentdrome" || name.starts_with("agentdrome-"))
        {
            rustix::fs::access(&path, rustix::fs::Access::EXEC_OK)
                .context("host or plugin is not executable")?;
        }
        if name == "agentdrome" {
            let mut magic = [0; 4];
            File::open(&path)?.read_exact(&mut magic)?;
            ensure!(magic == *b"\x7fELF", "expected a Linux host binary");
        }
        let mut file = File::open(&path)?;
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut length = 0u64;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
            length += n as u64;
            if let Some(content) = &mut capture {
                ensure!(length <= builtins::LIMIT, "oversized builtin inventory");
                content.extend_from_slice(&buffer[..n]);
            }
        }
        let actual: String = digest
            .finish()
            .as_ref()
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect();
        let after = path.symlink_metadata()?;
        ensure!(
            meta.dev() == after.dev()
                && meta.ino() == after.ino()
                && meta.mode() == after.mode()
                && regular(&after, owner)
                && length == after.len()
                && expected == actual,
            "distribution content changed or failed digest verification"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn rejects_ambiguous_or_unconfined_paths() {
        let sum = sha256([]);
        let valid = format!("{sum}  agentdrome\n{sum}  web/index.html\n");
        assert!(parse(&valid).is_ok());
        for name in [
            "/host",
            "..",
            "foo/../x",
            "x/.",
            "./foo",
            "foo//bar",
            "a\\b",
            "SHA256SUMS",
            "agentdrome",
            "web/index.html",
            "plugin\r",
        ] {
            assert!(parse(&format!("{valid}{sum}  {name}\n")).is_err(), "{name}");
        }
    }

    #[test]
    fn pins_manifest_and_checks_every_file_without_running_programs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
        let dir = tmp.path().join("release");
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join("web"))?;
        for path in [&dir, &dir.join("web")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        let host = dir.join("agentdrome");
        let html = dir.join("web/index.html");
        let sums = dir.join("SHA256SUMS");
        let sum = sha256(b"\x7fELF");
        let manifest = format!("{sum}  agentdrome\n{sum}  web/index.html\n");
        fs::write(&host, b"\x7fELF")?;
        fs::write(&html, b"\x7fELF")?;
        fs::write(&sums, &manifest)?;
        for path in [&html, &sums] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
        }
        let release = Release {
            dir: dir.clone(),
            sha256: sha256(&manifest),
            version: None,
        };
        assert!(release.verify().is_err());
        fs::set_permissions(&host, fs::Permissions::from_mode(0o755))?;
        release.verify()?;
        fs::write(
            &sums,
            format!("{}\n", manifest.trim_end().replace("  ", "   ")),
        )?;
        assert!(release.verify().is_err());
        fs::write(&sums, manifest)?;
        fs::write(&html, b"changed")?;
        assert!(release.verify().is_err());
        fs::remove_file(&html)?;
        assert!(release.verify().is_err());
        symlink(&host, &html)?;
        assert!(release.verify().is_err());
        fs::remove_file(&html)?;
        fs::hard_link(&host, &html)?;
        assert!(release.verify().is_err());
        fs::remove_file(&html)?;
        fs::write(&html, b"\x7fELF")?;
        fs::set_permissions(&html, fs::Permissions::from_mode(0o644))?;
        release.verify()?;
        fs::write(dir.join("unlisted"), [])?;
        assert!(release.verify().is_err());
        Ok(())
    }
}
