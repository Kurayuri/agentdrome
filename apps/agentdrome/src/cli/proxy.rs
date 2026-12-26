use crate::{client::Client, native};
use agentdrome_contracts::Invoke;
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::{ffi::OsString, path::Path};

#[derive(Subcommand)]
pub(super) enum Proxy {
    /// Check local bindings without contacting the upstream
    Status { app: String },
    /// Approve a local provider, model and protocol implementation. Invalidates old leases
    Enable {
        app: String,
        #[arg(long)]
        provider: String,
        #[arg(long)]
        apply: bool,
    },
    /// Revoke this app's leases. Existing upstream requests may still complete
    Disable {
        app: String,
        #[arg(long)]
        apply: bool,
    },
    /// Run a trusted local command with a loopback URL and an eight-hour proxy credential
    Exec {
        app: String,
        #[arg(last=true,required=true,num_args=1..)]
        command: Vec<OsString>,
    },
}

impl Proxy {
    pub async fn run(self, client: &Client, dir: &Path) -> Result<Value> {
        let (app, cap, input, apply) = match self {
            Self::Status { app } => (app, "proxy.status", json!({}), false),
            Self::Enable {
                app,
                provider,
                apply,
            } => (
                app,
                "proxy.configure",
                json!({"enabled":true,"provider_id":provider}),
                apply,
            ),
            Self::Disable { app, apply } => {
                (app, "proxy.configure", json!({"enabled":false}), apply)
            }
            Self::Exec { app, command } => {
                let mut args = command.into_iter();
                native::proxy::run(client, dir, &app, args.next(), args.collect()).await?;
                return Ok(Value::Null);
            }
        };
        client
            .action(Invoke::new(cap, input).app(app), "", apply)
            .await
    }
}
