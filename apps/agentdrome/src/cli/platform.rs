//! Static local diagnostics. This path must not acquire a host lock, connect to
//! a service, discover plugins, or create an identity.
use agentdrome_platform::state;
use anyhow::Result;
use serde_json::json;
use std::{
    env::consts::{ARCH, OS},
    io::{self, Write},
    path::Path,
};

pub(super) fn show(explicit: Option<&Path>, compact: bool, inspect_state: bool) -> Result<()> {
    let selection = if inspect_state {
        state::inspect(explicit).map(|(home, result)| (home, Some(result)))
    } else {
        state::resolve(explicit).map(|home| (home, None))
    };
    let home = match selection {
        Ok((home, Some(result))) => json!({
            "status": if result.blocked() { "blocked" } else { "candidate" },
            "location": serde_json::to_value(home)?,
            "inspection": {"status": result, "acl_checked": result.acl_checked()},
        }),
        Ok((home, None)) => json!({
            "status": "candidate",
            "location": serde_json::to_value(home)?,
        }),
        Err(error) => json!({"status":"blocked", "message":error.to_string()}),
    };
    let report = json!({
        "version": 1,
        "platform": OS,
        "arch": ARCH,
        "compiled": state::SUPPORT,
        "host": if state::SUPPORT.private_state { "enabled" } else { "unsupported_platform" },
        "state": home,
    });
    let mut out = io::stdout().lock();
    if compact {
        serde_json::to_writer(&mut out, &report)?;
    } else {
        serde_json::to_writer_pretty(&mut out, &report)?;
    }
    writeln!(out)?;
    Ok(())
}
