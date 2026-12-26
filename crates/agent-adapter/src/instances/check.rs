use super::{Native, local};
use agentdrome_plugin_sdk::{Call, Context};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Inspect each selected local profile independently. A directory record or
/// a ready API key is not proof of a working upstream login.
pub fn batch(
    ctx: &mut Context,
    call: &Call,
    inspect: impl Fn(&Call, &Path) -> Value,
) -> Result<Value> {
    local(call)?;
    let ids: Vec<Uuid> =
        serde_json::from_value(call.input["ids"].clone()).context("请提供账号 ID 列表")?;
    ensure!(
        (1..=32).contains(&ids.len()) && ids.iter().collect::<HashSet<_>>().len() == ids.len(),
        "每次检查 1 到 32 个不同的账号"
    );
    let start = Instant::now();
    let mut rows = Vec::new();
    for id in ids {
        let id = id.to_string();
        let mut row = json!({"account_id":id,"verified":false,"status":"binding_missing"});
        if start.elapsed() >= Duration::from_secs(24) {
            row["status"] = json!("timeout");
        } else if let Ok(account) = ctx.call("account.get", json!({"id":id}))
            && account["id"] == id
            && account["app"] == call.app
        {
            row["account_name"] = account["name"].clone();
            row["kind"] = account["kind"].clone();
            row["custody"] = account["custody"].clone();
            if account["kind"] == "api_key" {
                row["status"] = account["status"].clone();
                row["source"] = json!("account.list");
                row["message"] = json!("只检查密钥登记状态，未联系供应商。");
            } else if let Ok(profile) = Native::from_metadata(ctx, &call.app, &id, &account) {
                let mut scoped = call.clone();
                scoped.input = json!({"account_id":id,"quota":true});
                let state = inspect(&scoped, profile.home());
                row["source"] = json!("managed_cli");
                if state["account_id"] == id
                    && state["app"] == call.app
                    && state["instance"] == call.instance
                {
                    let confirmed = state["status"] == "authenticated"
                        && state["quota"]["status"] == "ready"
                        && state["quota"]["pool_ref"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty());
                    row["verified"] = json!(confirmed);
                    row["status"] = if confirmed {
                        json!("authenticated")
                    } else if state["quota"]["status"] == "ready" {
                        json!("unverified")
                    } else {
                        state["quota"]["status"].clone()
                    };
                    if confirmed {
                        row["plan"] = state["quota"]["plan"].clone()
                    }
                } else {
                    row["status"] = json!("unverified");
                }
                if call.app == "agy" {
                    row["message"] = json!("系统钥匙串可能共享，请在客户端核实当前实际账号。");
                }
            }
        }
        rows.push(row)
    }
    Ok(json!({"results":rows,"app":call.app,"network":false,"inference":false}))
}
