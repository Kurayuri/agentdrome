//! Temporary stdio app-server. No shared daemon or workspace socket.
use crate::quota_fields::{parse, plan, pool_ref};
use agentdrome_agent_adapter::{
    portable::{self, Cli, Client},
    quota::{current_observation, observation},
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};

pub fn run() -> Result<()> {
    portable::serve(Client {
        app: "codex",
        name: "Codex",
        login_command: "codex login",
        quota_source: "account/rateLimits/read",
        sync_env: "AGENTDROME_CODEX_QUOTA",
        // Installation does not imply an active daemon.
        runtime_status: |_| "unknown",
        login_status: |cli| {
            if cli.supports("login", "status") && cli.status(&["login", "status"]) == Some(0) {
                "authenticated"
            } else {
                "unknown"
            }
        },
        collect,
    })
}

struct Server<R, W> {
    reader: R,
    writer: W,
}

impl<R: BufRead, W: Write> Server<R, W> {
    fn send(&mut self, message: Value) -> Result<()> {
        writeln!(self.writer, "{message}")?;
        self.writer.flush()?;
        Ok(())
    }

    fn request(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        let mut request = json!({"id":id,"method":method});
        if !params.is_null() {
            request["params"] = params;
        }
        self.send(request)?;
        // Limit both the size and number of notifications before each reply.
        for _ in 0..16 {
            let mut line = Vec::new();
            self.reader
                .by_ref()
                .take(1024 * 1024)
                .read_until(b'\n', &mut line)?;
            ensure!(line.last() == Some(&b'\n'), "invalid app-server frame");
            let mut frame: Value = serde_json::from_slice(&line)?;
            if frame.get("id").is_none() && frame["method"].is_string() {
                continue;
            }
            ensure!(
                frame["id"] == id
                    && frame.get("method").is_none()
                    && frame.get("error").is_none()
                    && frame["result"].is_object(),
                "app-server query unavailable"
            );
            return Ok(frame["result"].take());
        }
        bail!("too many app-server notifications")
    }

    fn account(&mut self, id: u32) -> Result<Value> {
        self.request(id, "account/read", json!({"refreshToken":false}))
    }

    fn measure(mut self, node: &str) -> Result<Value> {
        self.request(1,"initialize",json!({
            "clientInfo":{"name":"agentdrome","title":"Agentdrome","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }))?;
        self.send(json!({"method":"initialized","params":{}}))?;
        let before = self.account(2)?;
        if before["requiresOpenaiAuth"] == false
            || !matches!(
                before["account"]["type"].as_str(),
                Some("chatgpt" | "chatgptAuthTokens")
            )
        {
            return observation("codex", "unknown", "unsupported", vec![]);
        }
        let limits = self.request(3, "account/rateLimits/read", Value::Null)?;
        let after = self.account(4)?;
        let measured = if after != before {
            Err("binding_changed")
        } else {
            parse(&limits)
                .map_err(|_| "invalid_response")
                .and_then(|metrics| {
                    if metrics.is_empty() {
                        Err("unavailable")
                    } else {
                        Ok(metrics)
                    }
                })
        };
        if let Some(id) = before["workspaceRouting"]["chatgptAccountId"]
            .as_str()
            .filter(|v| !v.trim().is_empty() && v.len() < 512)
        {
            return current_observation(
                node,
                "codex",
                &pool_ref(node, id),
                plan(&before),
                measured,
            );
        }
        // Older clients do not attest the workspace. Never assign these
        // counters to a managed identity or a guessed subscription pool.
        match measured {
            Ok(metrics) => observation("codex", "native", "ok", metrics),
            Err(_) => observation("codex", "unknown", "unavailable", vec![]),
        }
    }
}

fn collect(cli: &Cli, call: &Call) -> Result<Value> {
    if !cli.supports("app-server", "--listen") {
        return observation("codex", "unknown", "unsupported", vec![]);
    }
    let node = call.node.clone();
    cli.stdio(
        &["app-server", "--listen", "stdio://"],
        move |writer, output| {
            Server {
                reader: BufReader::new(output),
                writer,
            }
            .measure(&node)
        },
    )
    .or_else(|_| observation("codex", "unknown", "unavailable", vec![]))
}
