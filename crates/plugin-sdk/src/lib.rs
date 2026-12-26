//! Synchronous SDK for one-shot JSON-RPC plugins. stdout is reserved for the wire.
use agentdrome_contracts::MAX_FRAME;
pub use agentdrome_contracts::{Call, Capability, Effect, Manifest, Phase, Role, Visibility};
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
}
impl Context {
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
        self.sequence += 1;
        let id = format!("child-{}", self.sequence);
        write_frame(
            &json!({"jsonrpc":"2.0","id":id,"method":"host.call","params":{"capability":capability,"input":input}}),
        )?;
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
                handler(&mut Context::from_env()?, &call)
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
