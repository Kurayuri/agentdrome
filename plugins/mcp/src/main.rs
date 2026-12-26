//! One local catalog. Each sync operation targets exactly one native entry.
#[cfg(target_os = "linux")]
mod catalog;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod manifest;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod sync;

#[cfg(target_os = "linux")]
use agentdrome_plugin_sdk::{Call, Context, serve};
use anyhow::Result;
#[cfg(target_os = "linux")]
use serde_json::Value;

#[cfg(target_os = "linux")]
fn main() -> Result<()> {
    serve(manifest::manifest(), handle)
}

#[cfg(not(target_os = "linux"))]
fn main() -> Result<()> {
    anyhow::bail!("unsupported_platform: 原生 MCP 同步当前仅支持 Linux")
}

#[cfg(target_os = "linux")]
fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    use anyhow::ensure;
    ensure!(
        call.instance == "default" && !call.local_node.is_empty() && call.node == call.local_node,
        "请在本机选择默认实例"
    );
    let target = catalog::Target::parse(&call.app)?;
    let location = files::Location::native(target)?;
    run(ctx, call, target, location)
}

#[cfg(target_os = "linux")]
fn run(
    ctx: &Context,
    call: &Call,
    target: catalog::Target,
    location: files::Location,
) -> Result<Value> {
    let mut db = catalog::Database::open(
        ctx.data_dir(),
        call.phase == agentdrome_plugin_sdk::Phase::Apply,
    )?;
    match call.capability.as_str() {
        "mcp.save" | "mcp.remove" => db.change(call, target, &location),
        _ => sync::invoke(&mut db, call, target, location),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
