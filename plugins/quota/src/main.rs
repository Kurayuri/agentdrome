//! Dispatch only a catalog-issued target and revision. There is deliberately
//! no default when looking up an explicit provider or account.
mod catalog;

use agentdrome_metrics::{Metric, Observation};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, Phase, serve};
use anyhow::{Result, ensure};
use chrono::Utc;
use serde_json::{Value, json};

fn main() -> Result<()> {
    serve(
        Manifest::new("quota", "配额目标", "按账号、供应商和绑定版本查询原生订阅或第三方余额")
            .app("codex").app("agy").instance("default")
            .requires("account.list").requires("account.status")
            .requires("provider.list")
            .requires("quota.native").requires("quota.balance")
            .capability(Capability::new("quota.targets", "配额目标目录", Effect::Read)
                .input(json!({"type":"object","additionalProperties":false}))
                .output(json!({"type":"object","required":["targets"],"properties":{
                    "targets":{"type":"array","items":{"type":"object","required":[
                        "id","revision","node","app","kind","capability","available","status"]}}}}))
                .resource("quota"))
            .capability(Capability::new("quota.query", "按目标查询配额", Effect::Refresh)
                .resource("quota")
                .input(json!({"type":"object","additionalProperties":false,
                    "required":["id","revision"],"properties":{
                        "id":{"type":"string","minLength":1,"maxLength":256},
                        "revision":{"type":"string","minLength":1,"maxLength":256}}}))
                .output(json!({"type":"object","required":["id","app","provider","at","status","metrics","target_v2"]}))),
        handle,
    )
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.app.as_str(), "codex" | "agy") && call.instance == "default",
        "请选择支持的应用和默认实例"
    );
    if call.capability == "quota.targets" {
        return Ok(json!({"targets":catalog::list(ctx,call,None)?}));
    }
    ensure!(call.capability == "quota.query", "unknown quota operation");
    let entry = catalog::select(ctx, call)?;
    let preview = json!({"target":entry,"network":entry.available,"inference":false});
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(call.phase == Phase::Apply, "quota refresh must be approved");
    // Public confirmation carries the exact preview. A batch subcall inherits
    // approval from the caller and instead pins the issued ID and revision.
    ensure!(
        call.preview
            .as_ref()
            .is_none_or(|approved| approved == &preview),
        "目标状态或授权已改变，请重新预览"
    );
    let (status, metrics) = if !entry.available {
        (entry.status.as_str(), vec![])
    } else {
        let reply = ctx.call(entry.capability, entry.request);
        match catalog::select(ctx, call) {
            Ok(after) if after.target == entry.target && after.available => match reply {
                Ok(data) => checked(&data),
                Err(_) => ("unavailable", vec![]),
            },
            _ => ("binding_changed", vec![]),
        }
    };
    let mut event = Observation {
        app: call.app.clone(),
        id: Observation::new_id(),
        at: Utc::now().timestamp(),
        provider: entry
            .target
            .provider_ref
            .clone()
            .unwrap_or_else(|| entry.kind.to_owned()),
        target: Some(entry.target),
        status: status.to_owned(),
        metrics,
    };
    if event.validate().is_err() {
        event.status = "invalid_response".into();
        event.metrics.clear();
        event.validate()?;
    }
    Ok(json!(event))
}

/// A replacement cannot inject arbitrary status messages, a target or the
/// observation's identity. Broken or missing measurements remain unknown.
fn checked(data: &Value) -> (&'static str, Vec<Metric>) {
    let invalid = || ("invalid_response", vec![]);
    match data["status"].as_str() {
        Some("ok") => {
            let Ok(metrics) = serde_json::from_value::<Vec<Metric>>(data["metrics"].clone()) else {
                return invalid();
            };
            ("ok", metrics)
        }
        Some("auth_expired") => ("auth_expired", vec![]),
        Some("rate_limited") => ("rate_limited", vec![]),
        Some("binding_changed") => ("binding_changed", vec![]),
        Some("binding_missing") => ("binding_missing", vec![]),
        Some("hub_only") => ("hub_only", vec![]),
        Some("unavailable") => ("unavailable", vec![]),
        Some("unsupported") => ("unsupported", vec![]),
        Some("timeout") => ("timeout", vec![]),
        Some("unverified") => ("unverified", vec![]),
        Some("upstream_error") => ("upstream_error", vec![]),
        _ => invalid(),
    }
}
