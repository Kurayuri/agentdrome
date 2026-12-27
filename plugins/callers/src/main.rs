//! Local proxy authorization and attempt counters. The host holds the leases
//! and the sender holds request bytes. Neither belongs in this plugin.
mod admission;
mod manifest;
mod policy;
mod store;

use agentdrome_plugin_sdk::{Call, Context, Phase, now, serve};
use anyhow::{Context as _, Result, bail, ensure};
use rusqlite::TransactionBehavior;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn main() -> Result<()> {
    serve(manifest::manifest(), handle)
}

fn input<T: DeserializeOwned>(call: &Call) -> Result<T> {
    serde_json::from_value(call.input.clone()).context("调用方参数错误")
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.app.as_str(), "codex" | "agy")
            && call.instance == "default"
            && !call.local_node.is_empty()
            && call.node == call.local_node,
        "请在本机指定代理应用"
    );
    let write = call.phase == Phase::Apply;
    let mut db = store::open(ctx.data_dir(), write)?;
    let tx = db.transaction_with_behavior(if write {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let result = match call.capability.as_str() {
        "caller.save" | "caller.revoke" => policy::change(&tx, call, |id| {
            ctx.call("provider.get", serde_json::json!({"id":id}))
                .context("请检查所选本机供应商和账号状态")
        })?,
        "caller.list" => policy::list(&tx, &call.app, now())?,
        "caller.audit" => admission::audit(&tx, &call.app, input(call)?)?,
        "caller.check" => admission::check(&tx, &call.app, input(call)?)?,
        "caller.reserve" if write => admission::reserve(&tx, &call.app, input(call)?, now())?,
        "caller.finish" if write => admission::finish(&tx, &call.app, input(call)?)?,
        _ => bail!("不支持的调用方操作"),
    };
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests;
