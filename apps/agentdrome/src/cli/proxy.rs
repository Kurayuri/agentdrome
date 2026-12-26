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
    /// Read recent decisions and results without exposing request content
    History {
        app: String,
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Approve a local provider, model and protocol implementation. Invalidates old leases
    Enable {
        app: String,
        #[arg(long)]
        provider: String,
        /// Relative weight of the primary provider
        #[arg(long, requires = "candidate", value_parser = clap::value_parser!(u16).range(1..=1000))]
        weight: Option<u16>,
        /// Ordered alternative provider UUID[:weight]. Repeat for up to seven alternatives
        #[arg(long, value_parser = parse_candidate)]
        candidate: Vec<Value>,
        /// Permit a new candidate only after a proven connection failure or explicit rate-limit rejection
        #[arg(long, requires = "candidate")]
        allow_retry: bool,
        /// Approve one raw-content processor per stage, in request, privacy, event order
        #[arg(long, value_name = "STAGE=PLUGIN_ID", value_parser = parse_filter)]
        filter: Vec<Value>,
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
        /// Enforce a named caller's model, provider, concurrency and daily attempt limits
        #[arg(long)]
        caller: Option<String>,
        #[arg(last=true,required=true,num_args=1..)]
        command: Vec<OsString>,
    },
}

fn parse_filter(input: &str) -> std::result::Result<Value, String> {
    let (stage, id) = input.split_once('=').ok_or("请指定处理阶段和插件 ID")?;
    if !matches!(stage, "request" | "privacy" | "event") || !agentdrome_contracts::valid_id(id) {
        return Err("请使用 request、privacy 或 event 和有效的插件 ID".into());
    }
    Ok(json!({"stage":stage,"id":id}))
}

fn parse_candidate(input: &str) -> std::result::Result<Value, String> {
    let (id, weight) = input.split_once(':').unwrap_or((input, "1"));
    let id = uuid::Uuid::parse_str(id).map_err(|_| "请指定供应商 UUID")?;
    let weight = weight
        .parse::<u16>()
        .ok()
        .filter(|w| (1..=1000).contains(w))
        .ok_or("权重应为 1 到 1000 的整数")?;
    Ok(json!({"provider_id":id, "weight":weight}))
}

impl Proxy {
    pub async fn run(self, client: &Client, dir: &Path) -> Result<Value> {
        let (app, cap, input, apply) = match self {
            Self::Status { app } => (app, "proxy.status", json!({}), false),
            Self::History { app, offset, limit } => (
                app,
                "proxy.history",
                json!({"offset":offset, "limit":limit}),
                false,
            ),
            Self::Enable {
                app,
                provider,
                weight,
                candidate,
                allow_retry,
                filter,
                apply,
            } => {
                let mut input = json!({"enabled":true,"provider_id":provider});
                if !filter.is_empty() {
                    input["filters"] = Value::Array(filter);
                }
                if !candidate.is_empty() {
                    input["weight"] = json!(weight.unwrap_or(1));
                    input["alternatives"] = Value::Array(candidate);
                    input["allow_retry"] = json!(allow_retry);
                }
                (app, "proxy.configure", input, apply)
            }
            Self::Disable { app, apply } => {
                (app, "proxy.configure", json!({"enabled":false}), apply)
            }
            Self::Exec {
                app,
                caller,
                command,
            } => {
                let mut args = command.into_iter();
                native::proxy::run(client, dir, &app, caller, args.next(), args.collect()).await?;
                return Ok(Value::Null);
            }
        };
        client
            .action(Invoke::new(cap, input).app(app), "", apply)
            .await
    }
}
