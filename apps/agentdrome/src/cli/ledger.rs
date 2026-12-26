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
    /// Purge or compress old details in a closed UTC day range. Keeps all quota observations.
    Maintain {
        #[arg(long, value_parser = ["purge", "compact"])]
        mode: String,
        /// Source node ID in this ledger. This command never runs on a remote node.
        #[arg(long)]
        node_id: String,
        #[arg(long)]
        app: String,
        #[arg(long, value_parser = ["sessions", "gateway"])]
        channel: String,
        /// UTC midnight in Unix seconds, inclusive.
        #[arg(long)]
        from: i64,
        /// UTC midnight in Unix seconds, exclusive (at most 366 days).
        #[arg(long)]
        to: i64,
        /// Keep this many full days before today, plus today. No background job.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=36500))]
        retain_days: u32,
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
            Self::Maintain {
                mode,
                node_id,
                app,
                channel,
                from,
                to,
                retain_days,
                apply,
            } => (
                "telemetry.maintain",
                json!({"mode":mode,"node":node_id,"app":app,"channel":channel,
                  "from":from,"to":to,"retain_days":retain_days}),
                apply,
            ),
            Self::Recover { name, apply } => ("telemetry.recover", json!({"name":name}), apply),
        };
        client.action(Invoke::new(cap, input), "", apply).await
    }
}
