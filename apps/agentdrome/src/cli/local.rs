use crate::{client::Client, local::Schedule};
use agentdrome_contracts::{Invoke, Snapshot};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Subcommand)]
pub(super) enum Collection {
    /// Show saved and effective settings, last progress and errors. Does not scan
    Status,
    /// Inspect local job attempts, retries and interrupted operations
    Jobs,
    /// Pause automatic collection. In-flight calls and pending deliveries continue
    Pause {
        #[arg(long)]
        apply: bool,
    },
    /// Resume the configured schedule, preserving retry deadlines
    Resume {
        #[arg(long)]
        apply: bool,
    },
    /// Update one or more values. A running service applies the schedule immediately
    Set {
        /// Index local session logs
        #[arg(long)]
        usage: Option<bool>,
        /// May contact providers. This does not authorize model requests
        #[arg(long)]
        quota: Option<bool>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(10..=86_400))]
        seconds: Option<u64>,
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum Session {
    /// Show active remembered sessions, without credentials
    List,
    /// Revoke a single remembered browser by ID
    Revoke {
        id: String,
        #[arg(long)]
        apply: bool,
    },
}

async fn request(client: &Client, command: Value, apply: bool) -> Result<Value> {
    client
        .rpc("local", json!({"command":command,"apply":apply}))
        .await
}

impl Session {
    pub async fn run(self, client: &Client) -> Result<Value> {
        match self {
            Self::List => request(client, json!({"action":"sessions"}), false).await,
            Self::Revoke { id, apply } => {
                request(client, json!({"action":"revoke","id":id}), apply).await
            }
        }
    }
}

impl Collection {
    pub async fn run(self, client: &Client) -> Result<Value> {
        if matches!(self, Self::Jobs) {
            return request(client, json!({"action":"jobs"}), false).await;
        }
        let mut response = request(client, json!({"action":"collection"}), false).await?;
        let current = &mut response["result"];
        match self {
            Self::Jobs => unreachable!(),
            Self::Pause { apply } | Self::Resume { apply } => {
                let paused = matches!(self, Self::Pause { .. });
                request(
                    client,
                    json!({"action":"pause","paused":paused,"revision":current["revision"]}),
                    apply,
                )
                .await
            }
            Self::Status => {
                current["progress"] = progress(client).await?;
                Ok(response)
            }
            Self::Set {
                usage,
                quota,
                seconds,
                apply,
            } => {
                ensure!(
                    usage.is_some() || quota.is_some() || seconds.is_some(),
                    "Choose --usage, --quota or --seconds"
                );
                let saved: Schedule = serde_json::from_value(current["saved"].clone())?;
                let schedule = Schedule {
                    usage: usage.unwrap_or(saved.usage),
                    quota: quota.unwrap_or(saved.quota),
                    seconds: seconds.unwrap_or(saved.seconds),
                };
                let revision = current["revision"]
                    .as_u64()
                    .context("missing settings revision")?;
                request(
                    client,
                    json!({"action":"configure","revision":revision,"schedule":schedule}),
                    apply,
                )
                .await
            }
        }
    }
}

async fn progress(client: &Client) -> Result<Value> {
    let snapshot: Snapshot = serde_json::from_value(client.rpc("snapshot", json!({})).await?)?;
    let apps: BTreeSet<_> = snapshot
        .plugins
        .into_iter()
        .filter(|p| {
            p.status == "ready"
                && ["usage.collect", "quota.collect", "telemetry.health"]
                    .iter()
                    .any(|cap| p.manifest.find(cap).is_some())
        })
        .flat_map(|p| p.manifest.apps)
        .collect();
    let mut rows = vec![];
    for app in apps {
        let req = Invoke::new("telemetry.health", json!({})).app(&app);
        match client.action(req, "", false).await {
            Ok(reply) if reply["status"] == "ok" => rows.push(reply["result"].clone()),
            _ => rows.push(json!({"app":app,"last_error":"health_unavailable"})),
        }
    }
    Ok(json!(rows))
}
