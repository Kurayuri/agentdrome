//! Local transcript collector. Nothing from a transcript except metering fields crosses IPC.
mod agy;
mod codex;
#[cfg(target_os = "linux")]
mod extra;
mod journal;
mod read;
mod settings;
mod sources;

use agentdrome_metrics::{CostKind, Usage};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, serve};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub use extra::run as run_extra;

/// Each single-client binary supplies its own fixed application. Renaming a
/// program, changing its arguments or setting an environment variable cannot
/// make it discover a different client's home.
#[cfg(target_os = "linux")]
pub use extra::run_one;

#[cfg(not(target_os = "linux"))]
pub fn run_one(_: &str) -> Result<()> {
    anyhow::bail!("unsupported_platform: 其他应用会话采集当前仅支持 Linux")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scanner {
    Incremental,
    Rescan,
}

pub fn run(scanner: Scanner) -> Result<()> {
    let (manifest, apps) = match scanner {
        Scanner::Incremental => (
            Manifest::new(
                "usage",
                "会话用量",
                "从本机 Codex 与 Antigravity 会话提取用量",
            )
            .app("codex")
            .app("agy"),
            json!(["codex", "agy"]),
        ),
        Scanner::Rescan => (
            Manifest::new(
                "usage-rescan",
                "Codex 全量复核",
                "按内容重新读取 Codex 会话，使用独立的扫描日志",
            )
            .app("codex"),
            json!(["codex"]),
        ),
    };
    // Only Linux asks a native adapter to discover managed profile roots.
    #[cfg(target_os = "linux")]
    let manifest = manifest.requires("runtime.transcripts");
    let manifest = manifest
        .capability(Capability::new("usage.collect", "采集用量", Effect::Read)
            .input(json!({"type":"object","properties":{"app":{"enum":apps},"cursor":{"type":["string","null"]},"limit":{"type":"integer"}}}))
            .resource("usage")
            .output(json!({"type":"object","x-cursor-version":1,
                "required":["records","cursor","has_more","deferred",
                "source_id","generation","cursor_version"]})));
    serve(manifest, |ctx, call| handle(ctx, call, scanner))
}

fn handle(ctx: &mut Context, call: &Call, scanner: Scanner) -> Result<Value> {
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
    ensure!(
        scanner != Scanner::Rescan || app == "codex",
        "unsupported application"
    );
    let home = || {
        #[cfg(windows)]
        if let Some(path) = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Some(path);
        }
        std::env::var_os("HOME").map(PathBuf::from)
    };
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
    // Keep the default directory usable when its optional runtime is disabled
    // or speaks an incompatible descriptor version. No paths cross this RPC.
    let discover = cfg!(target_os = "linux") && !call.app.is_empty();
    let discovery = discover
        .then(|| ctx.call("runtime.transcripts", json!({})).ok())
        .flatten()
        .and_then(|value| sources::Discovery::from_reply(app, base.clone(), value).ok())
        .unwrap_or_else(|| sources::Discovery {
            homes: vec![sources::Source::default_home(app, base)],
            deferred: usize::from(discover),
            coverage: if discover {
                "unavailable"
            } else {
                "default_only"
            },
        });
    let mut page = journal::collect(ctx.data_dir(), app, &discovery.homes, req, scanner)?;
    page["coverage"] = json!(discovery.coverage);
    page["managed_profiles"] =
        json!((discovery.coverage != "unavailable").then(|| discovery.homes.len() - 1));
    let deferred = page["deferred"].as_u64().unwrap_or_default();
    page["deferred"] = json!(deferred.saturating_add(discovery.deferred as u64));
    Ok(page)
}

fn detail(app: &str, id: String, at: i64, tokens: [u64; 4]) -> Usage {
    let [input, output, cache_read, cache_write] = tokens;
    Usage {
        id,
        app: app.into(),
        at,
        model: "unknown".into(),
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
        metadata: None,
        quote: None,
    }
}
