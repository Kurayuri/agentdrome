//! A deliberately separate installation. Never ask the host for other clients'
//! credentials, settings or managed directories, or accept a path over IPC.
mod cache;
mod files;
mod gemini;
mod grok;
mod lines;
mod opencode;

use crate::{detail, journal};
use agentdrome_metrics::{Usage, UsageMetadata, observed};
use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, serve};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CLIENTS: [(&str, &str); 5] = [
    ("claude", "Claude Code"),
    ("gemini", "Gemini CLI"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("grokbuild", "Grok Build"),
];

pub fn run() -> Result<()> {
    let manifest = Manifest::new(
        "extra-usage",
        "其他应用会话用量",
        "仅读取默认目录中 Claude Code、Gemini CLI、OpenCode、Pi 和 Grok Build 的会话用量。获授权的配对中心可发起采集。",
    );
    serve_apps(manifest, &CLIENTS.map(|(app, _)| app))
}

pub fn run_one(app: &str) -> Result<()> {
    let (_, name) = CLIENTS
        .iter()
        .find(|(id, _)| *id == app)
        .context("unsupported application")?;
    let manifest = Manifest::new(
        format!("usage-{app}"),
        format!("{name} 会话用量"),
        format!("仅读取 {name} 默认目录的会话用量。获授权的配对中心可发起采集。"),
    );
    serve_apps(manifest, &[app])
}

fn serve_apps(mut manifest: Manifest, allowed: &[&str]) -> Result<()> {
    for &app in allowed {
        manifest = manifest.app(app);
    }
    let manifest = manifest.instance("default").capability(
        Capability::new("usage.collect", "采集其他应用会话用量", Effect::Read)
            .resource("usage")
            .input(
                json!({"type":"object","additionalProperties":false,"properties":{
                    "app":{"enum":allowed},"cursor":{"type":["string","null"]},
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                }}),
            )
            .output(json!({"type":"object","x-cursor-version":1,"required":[
                "records","cursor","has_more","deferred","source_id","generation","cursor_version"
            ]})),
    );
    serve(manifest, |ctx, call| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("missing home")?;
        collect(ctx.data_dir(), &home, call, allowed)
    })
}

fn collect(dir: &Path, home: &Path, call: &Call, allowed: &[&str]) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query
            && call.instance == "default"
            && call.capability == "usage.collect"
            && home.is_absolute(),
        "unsupported session target"
    );
    let fields = call.input.as_object().context("expected usage request")?;
    ensure!(
        fields
            .keys()
            .all(|k| matches!(k.as_str(), "app" | "cursor" | "limit"))
            && fields.get("limit").is_none_or(Value::is_u64),
        "invalid usage parameters"
    );
    let app = match fields.get("app") {
        Some(Value::String(s)) if call.app.is_empty() || call.app == *s => s.as_str(),
        Some(_) => anyhow::bail!("application mismatch"),
        None => &call.app,
    };
    // Invoke can specify the app in either field. Check the resolved value
    // before opening the journal or looking for any client data.
    ensure!(allowed.contains(&app), "unsupported application");
    let request = serde_json::from_value(call.input.clone()).context("invalid usage request")?;
    let mut page =
        journal::collect_with(dir, app, home, request, |db| cache::refresh(db, app, home))
            .map_err(|_| anyhow::anyhow!("cannot read session journal or cursor"))?;
    page["coverage"] = json!(if page["deferred"] == 0 {
        "default_only"
    } else {
        "partial"
    });
    page["managed_profiles"] = json!(0);
    Ok(page)
}

// IDs must remain compatible with imported cc-switch rows. Delimiters, paths,
// untrusted text and common credential prefixes are not valid ID components.
fn key(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 120
        && !value.contains("..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && safe_prefix(value))
    .then_some(value)
}

fn safe_prefix(value: &str) -> bool {
    !["sk-", "ghp_", "github_pat_", "xoxb-", "AIza", "Bearer"]
        .iter()
        .any(|p| value.starts_with(p))
}

fn model(value: &str) -> Option<String> {
    observed::model(value).filter(|s| s.split('/').all(safe_prefix))
}

/// Four disjoint dimensions. Limit counters to the range supported by the
/// historical import format. Do not silently coerce missing/negative counts.
fn count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|v| *v <= u32::MAX as u64)
}

fn event(app: &str, id: String, at: i64, tokens: [u64; 4], name: Option<&str>) -> Option<Usage> {
    if at <= 0
        || at > 253_402_300_799
        || id.len() > 256
        || tokens.iter().any(|&v| v > u32::MAX as u64)
    {
        return None;
    }
    let mut row = detail(app, id, at, tokens);
    let name = name.and_then(model);
    row.metadata = Some(UsageMetadata {
        source_ref: Some(format!("{app}:default")),
        ..UsageMetadata::default()
    });
    row.pricing_model.clone_from(&name);
    if let Some(name) = name {
        row.model = name;
    }
    Some(row)
}

#[cfg(test)]
mod tests;
