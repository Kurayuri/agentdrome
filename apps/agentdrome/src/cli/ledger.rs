use crate::client::Client;
use agentdrome_contracts::Invoke;
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub(super) enum Ledger {
    /// List local archive metadata without opening any backup
    Backups {
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Write NAME.jsonl to the local ledger's backups directory. Never overwrites
    Backup {
        name: String,
        #[arg(long)]
        apply: bool,
    },
    /// Merge missing rows only. Any conflicting record stops the entire merge
    Recover {
        name: String,
        #[arg(long)]
        apply: bool,
    },
}

impl Ledger {
    pub async fn run(self, client: &Client) -> Result<Value> {
        let (cap, input, apply) = match self {
            Self::Backups { limit, offset } => (
                "telemetry.backups",
                json!({"limit":limit,"offset":offset}),
                false,
            ),
            Self::Backup { name, apply } => ("telemetry.backup", json!({"name":name}), apply),
            Self::Recover { name, apply } => ("telemetry.recover", json!({"name":name}), apply),
        };
        client.action(Invoke::new(cap, input), "", apply).await
    }
}
