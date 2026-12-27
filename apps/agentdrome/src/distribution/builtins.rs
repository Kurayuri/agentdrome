//! The only product code allowed to run inside the host (ADR 0005).
//! This mapping is linked at build time, never loaded from a user manifest.
use agentdrome_contracts::{Fault, Manifest};
use agentdrome_core::{BuiltinHandler, Bundled};
use anyhow::{Result, ensure};

pub(super) const IDS: &[&str] = &["kicker", "lmfpd", "routing-fixed"];

fn refused(error: anyhow::Error) -> Fault {
    // Match the SDK: only the reviewed outer message is operator-visible.
    let text: String = error
        .to_string()
        .chars()
        .take(384)
        .filter(|c| !c.is_control())
        .collect();
    Fault::new("plugin_error", text)
}

pub(super) fn linked(id: &str) -> Option<(Manifest, BuiltinHandler)> {
    match id {
        "routing-fixed" => Some((agentdrome_routing::fixed_manifest(), |call| {
            agentdrome_routing::fixed(call).map_err(refused)
        })),
        "kicker" => Some((agentdrome_checks::kicker_manifest(), |call| {
            agentdrome_checks::check_kicker(call).map_err(refused)
        })),
        "lmfpd" => Some((agentdrome_checks::lmfpd_manifest(), |call| {
            agentdrome_checks::inspect_lmfpd(call).map_err(refused)
        })),
        _ => None,
    }
}

pub(super) fn register(inventory: &Manifest) -> Result<Option<Bundled>> {
    let Some((manifest, handler)) = linked(&inventory.id) else {
        return Ok(None);
    };
    ensure!(
        &manifest == inventory,
        "Incompatible linked builtin declaration"
    );
    Ok(Some(Bundled::builtin(manifest, handler)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reviewed_implementations_and_exact_declarations_can_register() {
        for &id in IDS {
            let (mut manifest, _) = linked(id).unwrap();
            assert_eq!(manifest.id, id);
            assert!(register(&manifest).unwrap().is_some());
            manifest.version.push_str("-other");
            assert!(register(&manifest).is_err());
        }
        for id in [
            "routing-ordered",
            "routing-weighted",
            "account-manual",
            "usage",
            "other",
        ] {
            assert!(linked(id).is_none());
        }
    }
}
