//! Only the authenticated local CLI reaches installation. Listing reads a
//! declaration file directly, without initializing a host or probing a program.
mod files;
mod index;
pub(crate) use index::Index;
#[cfg(test)]
mod tests;

use crate::{client::Client, host::invalid};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use agentdrome_core::Core;
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};
use index::{hash, version};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub(super) enum Catalog {
    /// Show declarations only. Does not start a host or execute any plugin
    List { index: PathBuf },
    /// Review the selected release. Execution needs --trust --sha256 --expect --apply
    Install(Install),
}

#[derive(Args, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Install {
    /// Local JSON index in a directory only its owner can modify
    index: PathBuf,
    id: String,
    /// Exact version from the source, never auto-select the latest
    #[arg(long)]
    version: String,
    /// Independently checked SHA-256 of this executable
    #[arg(long)]
    sha256: Option<String>,
    /// plan_sha256 from the reviewed local installation preview
    #[arg(long)]
    expect: Option<String>,
    /// Allow this exact program to execute its manifest request
    #[arg(long)]
    trust: bool,
    /// Register disabled, without grants or changes to bindings
    #[arg(long)]
    apply: bool,
}

impl Install {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.index.is_absolute() && valid_id(&self.id) && version(&self.version),
            "Specify a local index, plugin ID and exact version"
        );
        let reviewed = self.trust
            && self.sha256.as_deref().is_some_and(hash)
            && self.expect.as_deref().is_some_and(hash);
        ensure!(
            (self.apply && reviewed)
                || (!self.apply && !self.trust && self.sha256.is_none() && self.expect.is_none()),
            "Preview first. Confirmation requires --sha256 HASH --expect PLAN --trust --apply"
        );
        Ok(())
    }
}

impl Catalog {
    pub(super) async fn run(self, home: &Path) -> Result<Value> {
        match self {
            Self::List { index } => Ok(Index::read(&std::path::absolute(index)?)?.list()),
            Self::Install(mut request) => {
                request.index = std::path::absolute(request.index)?;
                request.validate()?;
                Client::open(home, crate::host::Startup::Inventory)
                    .await?
                    .rpc("catalog", json!(request))
                    .await
            }
        }
    }
}

pub(crate) async fn handle(core: &Core, params: Value) -> Outcome<Value> {
    let request: Install = serde_json::from_value(params).map_err(|_| invalid())?;
    request.validate().map_err(|_| invalid())?;
    let approval = request.sha256.zip(request.expect);
    let (entry, file) = tokio::task::spawn_blocking(move || {
        Index::read(&request.index)?.select(&request.id, &request.version)
    })
    .await
    .map_err(|_| invalid())?
    .map_err(|e| Fault::new("catalog_error", e.to_string()))?;
    if let Some((sha256, expect)) = approval {
        if sha256 != entry.sha256 || sha256 != entry.actual_sha256 {
            return Err(Fault::new(
                "conflict",
                "Executable does not match the approved SHA-256",
            ));
        }
        core.install_catalog(&entry, file, &expect).await
    } else {
        Ok(core.catalog_plan(&entry).await)
    }
}
