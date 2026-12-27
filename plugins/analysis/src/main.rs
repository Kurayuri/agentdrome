//! Read-only analytics. All data, including cycle costs, comes from the same
//! resolved telemetry owner via the host. No local cache or ledger handle.
mod page;
mod performance;
mod quota;
mod usage;
mod window;

use agentdrome_plugin_sdk::{Call, Context, Manifest, serve};
use anyhow::{Result, bail, ensure};
use serde_json::Value;

fn manifest() -> Manifest {
    Manifest::new(
        "analysis",
        "用量与配额分析",
        "统计趋势、费用、性能和配额周期",
    )
    .requires("telemetry.history")
    .requires("telemetry.quota")
    .requires("display.resolve")
    .requires("model-rules.compare")
    .capability(usage::capability())
    .capability(quota::capability())
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    let mut ledger = page::Ledger::new(|op, query| ctx.call(op, query));
    let result = match call.capability.as_str() {
        "analysis.usage" => usage::report(&mut ledger, call.input.clone())?,
        "analysis.quota" => quota::report(&mut ledger, call.input.clone())?,
        _ => bail!("unknown analysis operation"),
    };
    ensure!(
        serde_json::to_vec(&result)?.len() <= 6 * 1024 * 1024,
        "分析结果太大，请缩短时间范围或调小每页数量"
    );
    Ok(result)
}

fn main() -> Result<()> {
    serve(manifest(), handle)
}

#[cfg(test)]
mod tests;
