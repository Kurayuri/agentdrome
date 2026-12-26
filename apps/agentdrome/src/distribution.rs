//! The distribution chooses a plugin set, the default grants and the
//! capability families that share state. The kernel has no product names.
use agentdrome_core::Grants;
use anyhow::{Context, Result};
use std::path::PathBuf;

const BUNDLED: &[&str] = &[
    "accounts",
    "providers",
    #[cfg(target_os = "linux")]
    "codex",
    #[cfg(target_os = "linux")]
    "antigravity",
    "pricing",
    "usage",
    "telemetry",
    "sync",
    "gateway",
    "importer",
];
pub const LEDGER: &[&str] = &[
    "telemetry.ingest",
    "telemetry.summary",
    "telemetry.history",
    "telemetry.quota",
    "telemetry.export",
    "telemetry.restore",
];
pub const LEDGER_OPTIONAL: &[&str] = &["telemetry.import"];

pub fn plugins() -> Result<Vec<(String, PathBuf)>> {
    let dir = if let Some(dir) = std::env::var_os("AGENTDROME_PLUGIN_DIR") {
        PathBuf::from(dir).canonicalize()?
    } else {
        std::env::current_exe()?
            .parent()
            .context("cannot find binary directory")?
            .to_owned()
    };
    Ok(BUNDLED
        .iter()
        .map(|id| {
            (
                id.to_string(),
                dir.join(format!("agentdrome-{id}{}", std::env::consts::EXE_SUFFIX)),
            )
        })
        .collect())
}
pub fn grants() -> Grants {
    Grants::default()
        .own("telemetry", LEDGER)
        .own("telemetry", LEDGER_OPTIONAL)
        .global_group(&[
            "account.list",
            "account.get",
            "account.save",
            "account.remove",
            "account.resolve",
            "account.import",
        ])
        .global_group(&[
            "provider.list",
            "provider.get",
            "provider.save",
            "provider.remove",
            "provider.resolve",
            "provider.references",
            "provider.offers",
            "provider.receive",
            "catalog.import",
        ])
        .group(&[
            "provider.activate",
            "provider.deactivate",
            "runtime.launch",
            "runtime.transcripts",
        ])
        .application_group(&[
            "telemetry.sync",
            "telemetry.health",
            "telemetry.ack",
            "telemetry.pending",
            "telemetry.observe",
            "telemetry.flush",
        ])
        .global_group(&["pricing.list", "pricing.save", "pricing.quote"])
        .inherit_for("accounts", &["AGENTDROME_VAULT_KEY_FILE"])
        .inherit(&[
            "CODEX_HOME",
            "GEMINI_CLI_HOME",
            "AGENTDROME_CODEX_HOME",
            "AGENTDROME_AGY_HOME",
            "AGENTDROME_CODEX_BIN",
            "AGENTDROME_AGY_BIN",
            "AGENTDROME_SYNC_SECONDS",
            "AGENTDROME_SYNC_QUOTA",
            "PROXY_URL",
        ])
        .allow("providers", "account.resolve")
        .allow("importer", "catalog.import")
        .allow("importer", "account.import")
        .allow("providers", "account.import")
        .allow("accounts", "provider.references")
        .allow("gateway", "provider.resolve")
        .allow("usage", "runtime.transcripts")
        .allow("sync", "telemetry.ingest")
        .allow("sync", "quota.collect")
}
