//! Local intent and coordinated approvals. Only the owning adapters write
//! native configuration, never this plugin or a file in the project itself.
mod catalog;
mod history;
mod manifest;
mod model;
mod native;
mod operations;
mod plan;
mod store;
#[cfg(test)]
mod tests;
mod transfer;

use agentdrome_plugin_sdk::{Call, Context, Phase, serve};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::fs::File;
use store::Store;

pub fn run() -> Result<()> {
    serve(manifest::manifest(), handle)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        agentdrome_plugin_sdk::valid_id(&call.node)
            && call.node == call.local_node
            && matches!(call.app.as_str(), "codex" | "agy")
            && call.instance == "default",
        "仅支持本机 Codex 或 AGY 的 default 实例"
    );
    // Writers serialize the plan, child call and readback. Readers never
    // create files. A new process sees the durable intent after interruption.
    let lock = File::open(ctx.data_dir())?;
    if call.phase == Phase::Apply {
        lock.try_lock()?;
        ensure!(call.preview.is_some(), "请通过本机宿主单独预演并确认");
    } else {
        lock.try_lock_shared()?;
    }
    let mut store = Store::read(ctx, &call.app, &call.local_node)?;
    match call.capability.as_str() {
        "projects.list" => store.list(),
        "projects.save" | "projects.remove" => store.edit(ctx, call),
        "projects.plan" => plan::show(&store, ctx, call),
        "projects.apply" => operations::apply(&mut store, ctx, call),
        "projects.history" => operations::history(&store, call),
        "projects.rollback" => operations::rollback(&mut store, ctx, call),
        "projects.review" => operations::review(&mut store, ctx, call),
        "projects.export" => transfer::export(&store, ctx, call),
        "projects.import" => transfer::import(&mut store, ctx, call),
        _ => anyhow::bail!("未知的项目操作"),
    }
}
