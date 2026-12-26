use super::{cli, gemini_dir, hub::Hub};
use agentdrome_agent_adapter::account;
use anyhow::Result;
use serde_json::{Value, json};

pub fn status(instance: &str) -> Result<Value> {
    observe(instance, false)
}

pub fn verify(instance: &str) -> Result<Value> {
    observe(instance, true)
}

fn observe(instance: &str, verify_cli: bool) -> Result<Value> {
    let gemini = gemini_dir()?;
    let mut warnings = vec![];
    let unified = gemini.join("antigravity-unified-session").exists();
    let active = if unified { "unified" } else { "legacy" };
    let legacy_file = gemini.join("jetski-standalone-oauth-token").is_file();
    let unified_file = gemini
        .join("jetski-standalone-oauth-token-unified")
        .is_file();
    if (unified && legacy_file && !unified_file) || (!unified && !legacy_file && unified_file) {
        warnings.push("inactive_file_slot_only");
    }
    let hub = if instance == "default" {
        match Hub::local()?.authenticated() {
            Ok(value) => value,
            Err(_) => {
                warnings.push("hub_auth_unverified");
                None
            }
        }
    } else {
        None
    };
    let cli_status = cli::check_login(None);
    if let (Some(run), Some(shell)) = (hub, cli_status)
        && run != shell
    {
        warnings.push("cli_hub_disagree");
    }
    let (source, observed) = if !verify_cli && hub.is_some() {
        ("hub", hub)
    } else if cli_status.is_some() {
        ("cli", cli_status)
    } else {
        ("local_metadata", None)
    };
    let status = match observed {
        Some(true) => "authenticated",
        Some(false) => "signed_out",
        None if cli::installed().is_none() && !unified_file && !legacy_file => "unavailable",
        None => "unknown",
    };
    if instance == "desktop" {
        warnings.push("desktop_session_unverified");
    }
    let mut value = account("agy", instance, source, status, "native", warnings);
    value["file_slot"] = json!(active);
    value["local_files"] = json!({"legacy":legacy_file,"unified":unified_file});
    Ok(value)
}
