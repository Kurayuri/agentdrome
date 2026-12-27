//! Synchronous SDK for one-shot JSON-RPC plugins. stdout is reserved for the wire.
pub mod migration;
use agentdrome_contracts::MAX_FRAME;
pub use agentdrome_contracts::{
    Call, Capability, Effect, Manifest, NavigationEntry, Phase, Role, Visibility, delivery_digest,
    now, valid_id,
};
use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};

pub struct Context {
    data: PathBuf,
    home: PathBuf,
    host: PathBuf,
    sequence: u64,
    resolved: Option<Value>,
}
impl Context {
    /// Missing on protocol-v1 hosts predating dependency discovery. Entries
    /// report routing only; the host still authorizes every call independently.
    pub fn resolutions(&self) -> Option<&Value> {
        self.resolved.as_ref()
    }
    pub fn data_dir(&self) -> &Path {
        &self.data
    }
    pub fn home_dir(&self) -> &Path {
        &self.home
    }
    pub fn host_path(&self) -> &Path {
        &self.host
    }
    /// Send an ordered event to a streaming service consumer. A closed pipe cancels the request.
    pub fn emit(&self, event: Value) -> Result<()> {
        write_frame(&json!({"jsonrpc":"2.0","method":"host.emit","params":event}))
    }
    /// Ask the host to resolve a declared dependency at the current target.
    pub fn call(&mut self, capability: &str, input: Value) -> Result<Value> {
        self.callback("host.call", json!({"capability":capability,"input":input}))
    }
    /// Independent refreshes of the same declared dependency, in input order.
    /// Each result is a value or a stable error code. Never retries on failure.
    pub fn refresh_many(
        &mut self,
        capability: &str,
        inputs: &[Value],
        seconds: u64,
    ) -> Result<Vec<std::result::Result<Value, String>>> {
        let width = self
            .resolutions()
            .and_then(|r| r[capability]["parallel"].as_u64())
            .unwrap_or(0);
        ensure!(
            !inputs.is_empty() && inputs.len() as u64 <= width,
            "parallel refresh not supported"
        );
        let result = self.callback(
            "host.call_many",
            json!({"capability":capability,"inputs":inputs,"timeout_s":seconds}),
        )?;
        let rows = result.as_array().context("missing batch result")?;
        ensure!(rows.len() == inputs.len(), "incorrect refresh result count");
        rows.iter()
            .map(|r| {
                if let Some(code) = r["error_code"].as_str() {
                    Ok(Err(code.to_string()))
                } else {
                    Ok(Ok(r
                        .get("value")
                        .context("missing refresh result")?
                        .clone()))
                }
            })
            .collect()
    }
    fn callback(&mut self, method: &str, params: Value) -> Result<Value> {
        self.sequence += 1;
        let id = format!("child-{}", self.sequence);
        write_frame(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let reply = read_frame()?;
        ensure!(
            reply["jsonrpc"] == "2.0" && reply["id"] == id,
            "invalid host response"
        );
        if let Some(error) = reply.get("error") {
            bail!(
                "{}",
                error["message"].as_str().unwrap_or("dependency failed")
            )
        }
        reply
            .get("result")
            .cloned()
            .context("missing host response")
    }
    /// Intended for unit tests that exercise handlers without another plugin.
    pub fn for_test(root: impl Into<PathBuf>) -> Self {
        let data = root.into();
        Self {
            home: data.clone(),
            data,
            host: PathBuf::from("agentdrome"),
            sequence: 0,
            resolved: None,
        }
    }
    fn from_env() -> Result<Self> {
        let get = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .context("missing plugin host context")
        };
        Ok(Self {
            home: get("AGENTDROME_HOME")?,
            data: get("AGENTDROME_PLUGIN_DATA")?,
            host: get("AGENTDROME_HOST")?,
            sequence: 0,
            resolved: None,
        })
    }
}

fn read_frame() -> Result<Value> {
    let mut frame = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut frame)?;
    ensure!(
        frame.len() <= MAX_FRAME && frame.last() == Some(&b'\n'),
        "invalid frame"
    );
    Ok(serde_json::from_slice(&frame)?)
}
fn write_frame(value: &Value) -> Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    ensure!(frame.len() < MAX_FRAME, "frame too large");
    frame.push(b'\n');
    let mut out = io::stdout().lock();
    out.write_all(&frame)?;
    out.flush()?;
    Ok(())
}

/// An older v1 host can resolve a direct capability without checking its
/// transitive requirements. Never run an injected operation on that evidence.
fn check_injection(manifest: &Manifest, cap: &Capability, resolved: Option<&Value>) -> Result<()> {
    for name in &cap.inject {
        ensure!(
            manifest.requires.contains(name)
                && resolved.and_then(|r| r.get(name)).is_some_and(|entry| {
                    entry["id"].as_str().is_some_and(valid_id) && entry["injected"] == true
                }),
            "Host did not confirm required plugin services"
        );
    }
    Ok(())
}

pub fn serve(
    manifest: Manifest,
    handler: impl FnOnce(&mut Context, &Call) -> Result<Value>,
) -> Result<()> {
    let req = read_frame()?;
    let id = &req["id"];
    ensure!(
        req["jsonrpc"] == "2.0" && (id.is_string() || id.is_number()),
        "invalid request"
    );
    let result = (|| -> Result<Value> {
        match req["method"].as_str() {
            Some("manifest") => Ok(serde_json::to_value(&manifest)?),
            Some("invoke") => {
                let call: Call = serde_json::from_value(req["params"].clone())?;
                let cap = manifest
                    .find(&call.capability)
                    .context("unknown capability")?;
                ensure!(
                    (cap.effect == Effect::Read) == (call.phase == Phase::Query),
                    "invalid phase"
                );
                let mut ctx = Context::from_env()?;
                ctx.resolved = req.get("resolved").cloned();
                check_injection(&manifest, cap, ctx.resolutions())?;
                handler(&mut ctx, &call)
            }
            _ => bail!("unsupported method"),
        }
    })();
    match result {
        Ok(value) => write_frame(&json!({"jsonrpc":"2.0","id":id,"result":value})),
        Err(e) => {
            // A handler's top-level error is public. Do not include causes such
            // as raw upstream replies, terminal output, or database contents.
            let message = e.to_string().chars().take(384).collect::<String>();
            write_frame(&json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":message}}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_hosts_can_still_run_independent_capabilities_but_cannot_confirm_injection() {
        let manifest = Manifest::new("brief", "Brief", "").requires("billing.total");
        let cap = Capability::new("brief.show", "Show", Effect::Read);
        assert!(check_injection(&manifest, &cap, None).is_ok());
        let cap = cap.inject("billing.total");
        assert!(check_injection(&manifest, &cap, None).is_err());
        for bad in [
            json!({}),
            json!({"billing.total":{"id":"ledger","version":"1.0"}}),
            json!({"billing.total":{"id":"ledger","injected":"true"}}),
            json!({"billing.total":{"id":"","injected":true}}),
            json!({"billing.total":{"id":"ledger","injected":false}}),
        ] {
            assert!(check_injection(&manifest, &cap, Some(&bad)).is_err());
        }
        let resolved = json!({"billing.total":{"id":"ledger","injected":true}});
        assert!(check_injection(&manifest, &cap, Some(&resolved)).is_ok());
        assert!(
            check_injection(&Manifest::new("brief", "Brief", ""), &cap, Some(&resolved)).is_err()
        );
    }
}
