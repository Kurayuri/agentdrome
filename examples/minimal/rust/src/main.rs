//! A one-shot, read-only plugin. The SDK owns stdin and stdout.
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility, serve};
use anyhow::{Context, Result, ensure};
use serde_json::json;

fn main() -> Result<()> {
    let double = Capability::new("example.double", "Double a value", Effect::Read)
        .visibility(Visibility::Local)
        .input(
            json!({"type":"object","required":["value"],"additionalProperties":false,
            "properties":{"value":{"type":"integer","minimum":0,"maximum":1000000}}}),
        )
        .output(
            json!({"type":"object","required":["doubled"],"additionalProperties":false,
            "properties":{"doubled":{"type":"integer","minimum":0,"maximum":2000000}}}),
        );
    let manifest = Manifest::new("minimal-rust", "Minimal Rust", "")
        .version(env!("CARGO_PKG_VERSION"))
        .instance("default")
        .capability(double);
    serve(manifest, |_, call| {
        ensure!(
            call.instance == "default" && call.input.as_object().is_some_and(|o| o.len() == 1),
            "Expected one value on the default instance"
        );
        let n = call.input["value"]
            .as_u64()
            .filter(|v| *v <= 1_000_000)
            .context("Expected an integer between 0 and 1000000")?;
        Ok(json!({"doubled":n*2}))
    })
}
