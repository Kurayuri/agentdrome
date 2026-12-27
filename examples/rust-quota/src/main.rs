//! Check a proposed reservation using three local counts. Nothing is reserved.
use agentdrome_plugin_sdk::{Manifest, serve};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

fn count(input: &Value, key: &str) -> Result<u64> {
    input[key]
        .as_u64()
        .filter(|n| *n <= 9_007_199_254_740_991)
        .context("expected a nonnegative safe integer")
}

fn check(input: &Value) -> Result<Value> {
    ensure!(
        input.as_object().is_some_and(|obj| obj.len() == 3),
        "expected only limit, used and requested"
    );
    let available = count(input, "limit")?.saturating_sub(count(input, "used")?);
    let requested = count(input, "requested")?;
    ensure!(requested > 0, "requested must be positive");
    Ok(json!({ "available": available, "allowed": requested <= available }))
}

fn main() -> Result<()> {
    let manifest: Manifest = serde_json::from_str(include_str!("../manifest.json"))?;
    serve(manifest, |_, call| check(&call.input))
}
