//! Local transcript collector. Nothing from a transcript except metering fields crosses IPC.
mod agy;
mod codex;
mod journal;
mod read;

use agentdrome_metrics::{CostKind, Usage};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, serve};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;

fn main() -> Result<()> {
    let manifest = Manifest::new("usage", "会话用量", "从本机 Codex 与 Antigravity 会话提取用量")
        .app("codex")
        .app("agy")
        .requires("runtime.transcripts")
        .capability(Capability::new("usage.collect", "采集用量", Effect::Read)
            .input(json!({"type":"object","properties":{"app":{"enum":["codex","agy"]},"cursor":{"type":["string","null"]},"limit":{"type":"integer"}}}))
            .resource("usage")
            .output(json!({"type":"object","required":["records","cursor","has_more","deferred"]})));
    serve(manifest, handle)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.capability == "usage.collect",
        "unsupported usage capability"
    );
    let supplied = call.input["app"].as_str().unwrap_or_default();
    ensure!(
        call.app.is_empty() || supplied.is_empty() || call.app == supplied,
        "application mismatch"
    );
    let app = if call.app.is_empty() {
        supplied
    } else {
        call.app.as_str()
    };
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = match app {
        "codex" => std::env::var_os("AGENTDROME_CODEX_HOME")
            .or_else(|| std::env::var_os("CODEX_HOME"))
            .map(PathBuf::from)
            .or_else(|| home().map(|p| p.join(".codex"))),
        "agy" => std::env::var_os("AGENTDROME_AGY_HOME")
            .or_else(|| std::env::var_os("GEMINI_CLI_HOME"))
            .map(PathBuf::from)
            .or_else(|| home().map(|p| p.join(".gemini"))),
        _ => anyhow::bail!("unsupported usage application"),
    }
    .context("missing application home")?;
    let req: journal::Request = serde_json::from_value(call.input.clone())?;
    // Discovery is optional. A disabled runtime must not prevent collection
    // of the native default directory. Only aggregate counts leave this call.
    let managed = if cfg!(target_os = "linux") && !call.app.is_empty() {
        ctx.call("runtime.transcripts", json!({}))
            .ok()
            .and_then(|mut v| serde_json::from_value::<Vec<PathBuf>>(v["roots"].take()).ok())
    } else {
        Some(Vec::new())
    };
    let mut page = journal::collect(
        ctx.data_dir(),
        app,
        &base,
        managed.as_deref().unwrap_or_default(),
        req,
    )?;
    page["managed_profiles"] = json!(managed.as_ref().map(Vec::len));
    if managed.is_none() {
        page["deferred"] = json!(page["deferred"].as_u64().unwrap_or_default() + 1);
    }
    Ok(page)
}

fn detail(app: &str, id: String, at: i64, model: String, tokens: [u64; 4]) -> Usage {
    let [input, output, cache_read, cache_write] = tokens;
    Usage {
        id,
        app: app.into(),
        at,
        model,
        provider: format!("_{app}_session"),
        input,
        output,
        cache_read,
        cache_write,
        tier: None,
        tier_source: None,
        effort: None,
        source: format!("{app}_session"),
        cost_usd: None,
        cost_kind: CostKind::Unknown,
        requests: 1,
        end: None,
        latency_ms: None,
        first_token_ms: None,
        status_code: None,
        revision: 0,
        request_model: None,
        pricing_model: None,
        success_count: None,
        avg_latency_ms: None,
    }
}
