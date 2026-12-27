//! A local v1 consumer. Only the calculation needs another plugin.
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility, serve};
use anyhow::{Context, Result};
use serde_json::json;

const DOUBLE: &str = "example.double";
const HELP: &str = "example.odd.help";

fn main() -> Result<()> {
    let odd = Capability::new("example.odd", "Odd number at index", Effect::Read)
        .visibility(Visibility::Local)
        .inject(DOUBLE)
        .input(json!({
            "type": "object", "required": ["value"], "additionalProperties": false,
            "properties": {"value": {"type": "integer", "minimum": 0, "maximum": 1_000_000}}
        }))
        .output(json!({
            "type": "object", "required": ["odd"], "additionalProperties": false,
            "properties": {"odd": {"type": "integer", "minimum": 1, "maximum": 2_000_001}}
        }));
    let help = Capability::new(HELP, "Odd number usage", Effect::Read)
        .visibility(Visibility::Local)
        .input(json!({"type": "object", "additionalProperties": false}))
        .output(json!({
            "type": "object", "required": ["usage"], "additionalProperties": false,
            "properties": {"usage": {"type": "string"}}
        }));
    let manifest = Manifest::new("rust-odd", "Odd numbers", "Compute 2 × value + 1")
        .version(env!("CARGO_PKG_VERSION"))
        .instance("default")
        .requires(DOUBLE)
        .capability(odd)
        .capability(help);

    serve(manifest, |ctx, call| {
        if call.capability == HELP {
            return Ok(json!({"usage": "example.odd takes an integer value from 0 to 1000000"}));
        }
        // The host selects the implementation and checks the caller's grant.
        let reply = ctx.call(DOUBLE, call.input.clone())?;
        let doubled = reply["doubled"]
            .as_u64()
            .filter(|value| *value <= 2_000_000 && value % 2 == 0)
            .context("Expected an even value from example.double")?;
        Ok(json!({"odd": doubled + 1}))
    })
}
