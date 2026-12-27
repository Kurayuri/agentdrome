//! A one-shot Rust consumer. The host resolves brief.show for this call.
use agentdrome_plugin_sdk::{Manifest, serve};
use anyhow::{Context, Result, ensure};
use serde_json::json;

fn main() -> Result<()> {
    let manifest: Manifest = serde_json::from_str(include_str!("../manifest.json"))?;
    serve(manifest, |ctx, call| {
        ensure!(
            call.input.as_object().is_some_and(|obj| obj.is_empty()),
            "expected an empty object"
        );
        let brief = ctx.call("brief.show", json!({}))?;
        let requests = brief["requests"]
            .as_u64()
            .filter(|n| *n <= 9_007_199_254_740_991)
            .context("invalid request count")?;
        let quota = &brief["quota_percent"];
        ensure!(
            quota.is_null() || quota.as_f64().is_some_and(|p| (0.0..=100.0).contains(&p)),
            "invalid quota percentage"
        );
        let label = if quota.is_null() {
            "未知".to_owned()
        } else {
            format!("{quota}%")
        };
        Ok(json!({
            "requests": requests,
            "quota_percent": quota,
            "message": format!("已保存 {requests} 次请求，最近配额读数为{label}。")
        }))
    })
}
