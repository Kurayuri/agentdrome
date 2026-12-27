//! CLI-only local paths. The Web and peer management protocol accepts only
//! target-local staging identifiers or a session-bound upload receipt.
use crate::{client::Client, host::invalid};
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::{Core, PackageChange, package::PackageCandidate};
use anyhow::Result;
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc};

#[derive(Args, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    /// Publish only this previously reviewed confirmation digest
    #[arg(long, requires = "apply")]
    expect: Option<String>,
    #[arg(long, requires = "expect")]
    apply: bool,
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Package {
    /// Show installed directory packages and their rollback versions
    List,
    /// Validate and review static files. Do not run any component
    Inspect { path: PathBuf },
    /// Install or upgrade a local directory. Preview first without flags
    Install {
        path: PathBuf,
        /// Trust the component programs to run as this user
        #[arg(long, requires = "apply")]
        trust: bool,
        #[command(flatten)]
        approval: Approval,
    },
    /// Restore the previously checked directory release
    Rollback {
        id: String,
        /// Trust the recovered component programs
        #[arg(long, requires = "apply")]
        trust: bool,
        #[command(flatten)]
        approval: Approval,
    },
    /// Unregister a disabled and unbound package. Preserve private data
    Uninstall {
        id: String,
        #[command(flatten)]
        approval: Approval,
    },
}

impl Package {
    pub(crate) async fn run(mut self, client: &Client) -> Result<Value> {
        if let Self::Inspect { path } | Self::Install { path, .. } = &mut self {
            // Never canonicalize symlinks into an approved directory.
            *path = std::path::absolute(&path)?;
        }
        client.rpc("package", json!(self)).await
    }
}

async fn read(path: PathBuf) -> Outcome<PackageChange> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    tokio::task::spawn_blocking(move || {
        PackageCandidate::read(&path).map(|package| PackageChange::Install(Arc::new(package)))
    })
    .await
    .map_err(|_| Fault::new("storage_error", "Package inspection failed"))?
}

pub(crate) async fn handle(core: &Arc<Core>, params: Value) -> Outcome<Value> {
    let request = serde_json::from_value(params).map_err(|_| invalid())?;
    let (change, approval, trusted) = match request {
        Package::List => return Ok(core.packages().await),
        Package::Inspect { path } => (read(path).await?, Approval::default(), false),
        Package::Install {
            path,
            trust,
            approval,
        } => (read(path).await?, approval, trust),
        Package::Rollback {
            id,
            trust,
            approval,
        } => (PackageChange::Rollback(id), approval, trust),
        Package::Uninstall { id, approval } => (PackageChange::Uninstall(id), approval, true),
    };
    let mut report = core.preview_package(change.clone()).await?;
    let confirmation = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&report).map_err(|_| invalid())?)
    );
    if !approval.apply {
        if approval.expect.is_some() {
            return Err(invalid());
        }
        report["confirmation"] = json!(confirmation);
        return Ok(report);
    }
    if !trusted {
        return Err(Fault::new(
            "forbidden",
            "Use --trust only for reviewed component programs",
        ));
    }
    if approval.expect.as_deref() != Some(&confirmation) {
        return Err(Fault::new(
            "conflict",
            "Package preview changed. Inspect again.",
        ));
    }
    let mut result = core.apply_package(change, &report, || Ok(())).await?;
    result["applied"] = json!(true);
    Ok(result)
}
