//! Check the candidate's own signed inventory, without starting Node or
//! requiring a future host to ship this manager's exact runtime bytes.
use super::{checksums, regular, sha256, uid};
use crate::cli::rollout::unit::version;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, fs, path::Path};

const INDEX: &str = "cordis/SHA256SUMS";

#[cfg(test)]
mod tests;

pub(super) fn verify(
    release: &Path,
    host_version: Option<&str>,
    mut resources: BTreeMap<&str, &str>,
) -> Result<()> {
    // A pre-runtime host may lack a version in an older rollout journal.
    // Development hosts still reporting 0.2.1 ship the full tree. Verify
    // every such tree even when the numeric version predates the change.
    if resources.is_empty() {
        ensure!(
            host_version
                .map(version)
                .transpose()?
                .is_none_or(|v| v <= [0, 2, 1]),
            "release is missing the Cordis runtime"
        );
        return Ok(());
    }
    let expected = resources
        .remove(INDEX)
        .context("missing Cordis inventory")?;
    let index = release.join("runtime").join(INDEX);
    let metadata = index.symlink_metadata()?;
    ensure!(
        regular(&metadata, uid()?) && metadata.len() <= 4 * 1024 * 1024,
        "unsafe Cordis inventory"
    );
    let bytes = fs::read(index)?;
    ensure!(sha256(&bytes) == expected, "changed Cordis inventory");
    let files = checksums(std::str::from_utf8(&bytes)?)?;
    for required in [
        "bootstrap.mjs",
        "package.json",
        "package-lock.json",
        "NOTICES.md",
        "node_modules/@deepseek-ai/cordis/package.json",
        "node_modules/@deepseek-ai/cordis/LICENSE",
    ] {
        ensure!(files.contains_key(required), "incomplete Cordis runtime");
    }
    ensure!(
        resources.len() == files.len()
            && resources.iter().all(|(path, digest)| {
                path.strip_prefix("cordis/")
                    .is_some_and(|name| files.get(name) == Some(digest))
            }),
        "Cordis resources do not match the release inventory"
    );
    Ok(())
}
