//! The linked host pins the exact programs built for its platform. Moving a
//! release can change its directory, never the source of a grant.
use super::BUNDLED;
use agentdrome_contracts::Manifest;
use agentdrome_core::Bundled;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::Path;

const TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/distribution.json"));
const TARGET: &str = env!("AGENTDROME_TARGET");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    format: u32,
    target: String,
    plugins: Vec<Entry>,
    builtins: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    sha256: String,
    manifest: Manifest,
}

pub(super) fn load(dir: &Path) -> Result<Vec<Bundled>> {
    // Unit tests link a harness without a native package. Never discover a
    // sibling from Cargo's deps directory or grant it distribution authority.
    #[cfg(test)]
    if TABLE.is_empty() {
        // Preserve reserved names for management tests (for example,
        // previewing the disable of a missing default). All slots fail closed.
        return BUNDLED
            .iter()
            .map(|id| {
                Bundled::process_v1(
                    Default::default(),
                    "0".repeat(64),
                    Manifest::new(*id, *id, ""),
                )
                .map_err(Into::into)
            })
            .collect();
    }
    decode(TABLE, dir)
}

fn decode(bytes: &[u8], dir: &Path) -> Result<Vec<Bundled>> {
    ensure!(
        !bytes.is_empty(),
        "Missing built-in program inventory. Build the complete host with ./scripts/framework build"
    );
    let table: Table = serde_json::from_slice(bytes).context("Invalid linked program inventory")?;
    ensure!(
        table.builtins == super::builtins::IDS
            && table
                .builtins
                .iter()
                .all(|id| BUNDLED.contains(&id.as_str())),
        "Incorrect linked builtin set"
    );
    table.resolve(dir, BUNDLED)
}

impl Table {
    fn resolve(self, dir: &Path, allowed: &[&str]) -> Result<Vec<Bundled>> {
        ensure!(
            self.format == 1 && self.target == TARGET && self.plugins.len() == allowed.len(),
            "Incompatible linked program inventory"
        );
        self.plugins
            .into_iter()
            .zip(allowed)
            .map(|(entry, &id)| {
                ensure!(
                    entry.id == id && entry.manifest.id == id,
                    "Unexpected linked program"
                );
                if let Some(builtin) = super::builtins::register(&entry.manifest)? {
                    return Ok(builtin);
                }
                let exe = dir.join(format!("agentdrome-{id}{}", std::env::consts::EXE_SUFFIX));
                Bundled::process_v1(exe, entry.sha256, entry.manifest).map_err(Into::into)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Table {
        Table {
            format: 1,
            target: TARGET.into(),
            builtins: Vec::new(),
            plugins: vec![Entry {
                id: "example".to_owned(),
                sha256: "ab".repeat(32),
                manifest: Manifest::new("example", "Example", ""),
            }],
        }
    }

    #[test]
    fn a_standalone_binary_cannot_obtain_its_table_from_disk() {
        assert!(decode(&[], Path::new(".")).is_err());
        assert!(decode(b"{}", Path::new(".")).is_err());
    }

    #[test]
    fn only_the_exact_release_set_can_register() {
        let valid = |t: Table| t.resolve(Path::new("."), &["example"]).is_ok();
        assert!(valid(table()));
        let mut t = table();
        t.target.push_str("-other");
        assert!(!valid(t));
        let mut t = table();
        t.format = 2;
        assert!(!valid(t));
        let mut t = table();
        t.plugins.clear();
        assert!(!valid(t));
        let mut t = table();
        t.plugins.extend(table().plugins);
        assert!(!valid(t));
        let mut t = table();
        t.plugins[0].sha256.clear();
        assert!(!valid(t));
        let mut t = table();
        t.plugins[0].id = "different".to_owned();
        assert!(!valid(t));
        let mut t = table();
        t.plugins[0].manifest.id = "different".to_owned();
        assert!(!valid(t));
    }
}
