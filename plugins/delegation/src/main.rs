//! Local-only training plugin for the provider contract. No real account,
//! gateway, network, model, cross-device login or automatic job is involved.
mod demo;
mod manifest;
mod state;
mod store;

use agentdrome_plugin_sdk::{Call, Phase, now, serve, valid_id};
use anyhow::{Result, ensure};
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};
use std::path::Path;

const MAX_REVISION: u64 = (1 << 53) - 1;

fn main() -> Result<()> {
    serve(manifest::manifest(), |ctx, call| {
        run(ctx.data_dir(), call, now)
    })
}

fn run(dir: &Path, call: &Call, clock: impl FnOnce() -> i64) -> Result<Value> {
    ensure!(
        call.app == demo::APP
            && call.instance == "default"
            && valid_id(&call.local_node)
            && call.local_node == call.node,
        "仅支持本机默认实例的委托演练"
    );
    let read = matches!(
        call.capability.as_str(),
        "delegation.status" | "delegation.audit"
    );
    ensure!(
        (call.phase == Phase::Query) == read && (!read || call.input == json!({})),
        "无效的调用阶段或参数"
    );
    let apply = call.phase == Phase::Apply;
    ensure!(call.preview.is_some() == apply, "提交演练操作前请先预览");
    let mut db = store::open(dir, apply)?;
    let tx = db.transaction_with_behavior(if apply {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let mut state = store::load(&tx, &call.local_node)?;
    let at = clock();
    let result = match call.capability.as_str() {
        "delegation.status" => state.status(at),
        "delegation.audit" => store::audit(&tx, &state)?,
        _ => state.change(call, at)?,
    };
    if apply {
        store::save(&tx, &state, call, at, &result)?;
    }
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests;
