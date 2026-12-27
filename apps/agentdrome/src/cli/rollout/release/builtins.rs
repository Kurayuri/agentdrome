//! The release format records a closed set of linked handlers. Only a
//! complete, verified inventory can account for an absent executable.
use super::super::unit::version;
use agentdrome_contracts::valid_id;
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const FILE: &str = "agentdrome-builtins.json";
pub(super) const LIMIT: u64 = 4096;
const V1: [&str; 3] = ["kicker", "lmfpd", "routing-fixed"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    format: u8,
    host_sha256: String,
    plugins: [String; V1.len()],
}

pub(super) fn verify(
    host_version: Option<&str>,
    files: &BTreeMap<&str, &str>,
    marker: Option<&[u8]>,
    enabled: &BTreeSet<String>,
) -> Result<()> {
    if let Some(bytes) = marker {
        // Serde also accepts a positional array for a struct. Only the
        // named object is part of the signed package format.
        ensure!(
            bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'),
            "expected a builtin inventory object"
        );
        let inventory: Inventory = serde_json::from_slice(bytes)?;
        ensure!(
            inventory.format == 1
                && inventory.host_sha256 == files["agentdrome"]
                && inventory.plugins == V1,
            "invalid builtin inventory or host digest"
        );
        ensure!(
            V1.iter()
                .all(|id| !files.contains_key(format!("agentdrome-{id}").as_str())),
            "an executable shadows a linked builtin"
        );
    } else {
        // Older journals may lack a version. An unmarked package must
        // provide every enabled executable, including the three v1 IDs.
        ensure!(
            host_version
                .map(version)
                .transpose()?
                .is_none_or(|v| v < [0, 3, 0]),
            "release is missing the builtin inventory"
        );
    }
    ensure!(
        enabled.iter().all(|id| {
            let program = format!("agentdrome-{id}");
            valid_id(id)
                && program != FILE
                && (files.contains_key(program.as_str())
                    || marker.is_some() && V1.contains(&id.as_str()))
        }),
        "target distribution is missing an enabled bundled plugin"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
