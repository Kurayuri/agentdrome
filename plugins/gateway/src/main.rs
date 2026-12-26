//! Submit one request. Hub assignments and local proxy routes use separate
//! capabilities. Neither accepts a client-supplied destination or credential.
mod filters;
mod meter;
mod protocol;
mod response;
use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Role, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const REQUEST_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    provider_id: String,
    revision: u64,
    generation: Option<String>,
    #[serde(default)]
    allow_retry: bool,
    method: String,
    path: String,
    sse: bool,
    body: String,
}

fn main() -> Result<()> {
    let mut manifest = Manifest::new(
        "gateway",
        "模型转发",
        "保留中心固定转发。本机代理需单独启用，按协议选择处理请求正文的实现。",
    )
    .requires("provider.resolve")
    .requires("proxy.resolve")
    .requires("gateway.filter.request")
    .requires("gateway.filter.privacy")
    .requires("gateway.filter.event")
    .permission("network")
    .permission("model-content")
    .capability(
        Capability::new("gateway.validate", "核对调用方请求范围", Effect::Read)
            .visibility(Visibility::Private),
    )
    .capability(
        Capability::new("gateway.forward", "中心固定转发", Effect::Write)
            .visibility(Visibility::Private),
    );
    for (wire, title) in [
        ("responses", "Responses"),
        ("gemini", "Gemini"),
        ("chat", "Chat Completions"),
        ("anthropic", "Anthropic Messages"),
    ] {
        manifest = manifest.capability(
            Capability::new(
                format!("gateway.local.{wire}"),
                format!("本机转发 {title}"),
                Effect::Write,
            )
            .description("接收完整请求和响应，仅用于本机已确认的供应商。")
            .visibility(Visibility::Private),
        );
    }
    serve(manifest, handle)
}

fn wire(call: &Call, req: &Request) -> Result<&'static str> {
    ensure!(
        call.phase == Phase::Apply,
        "forwarding requires a private stream"
    );
    if call.capability == "gateway.forward" {
        ensure!(
            call.role == Role::Hub && req.generation.is_none() && !req.allow_retry,
            "requires a hub"
        );
        return match call.app.as_str() {
            "codex" => Ok("responses"),
            "agy" => Ok("gemini"),
            _ => anyhow::bail!("unknown relay application"),
        };
    }
    ensure!(
        !call.node.is_empty()
            && call.node == call.local_node
            && call.instance == "default"
            && req.generation.is_some(),
        "local proxy requires a local lease"
    );
    match (call.app.as_str(), call.capability.as_str()) {
        ("codex", "gateway.local.responses") => Ok("responses"),
        ("codex", "gateway.local.chat") => Ok("chat"),
        ("codex", "gateway.local.anthropic") => Ok("anthropic"),
        ("agy", "gateway.local.gemini") => Ok("gemini"),
        _ => anyhow::bail!("unsupported local protocol"),
    }
}

// Reject duplicate model selectors. A JSON object decoded into a Value would
// otherwise lose duplicates while the unmodified wire bytes retained them.
#[derive(Deserialize)]
struct Selectors {
    #[serde(rename = "model")]
    _model: Option<serde::de::IgnoredAny>,
    #[serde(rename = "generateContentRequest", alias = "generate_content_request")]
    _nested: Option<NestedSelector>,
}

#[derive(Deserialize)]
struct NestedSelector {
    #[serde(rename = "model")]
    _model: Option<serde::de::IgnoredAny>,
}

fn decode(
    method: &str,
    path: &str,
    encoded: &str,
    wire: &str,
    sse: bool,
) -> Result<(Vec<u8>, Option<Value>)> {
    protocol::check(wire, method, path, sse)?;
    ensure!(
        encoded.len() <= REQUEST_LIMIT.div_ceil(3) * 4,
        "oversize request"
    );
    let body = STANDARD
        .decode(encoded)
        .context("invalid request encoding")?;
    ensure!(body.len() <= REQUEST_LIMIT, "oversize request");
    let payload = if method == "POST" {
        let payload: Value = serde_json::from_slice(&body).context("invalid JSON payload")?;
        ensure!(payload.is_object(), "invalid JSON payload");
        Some(payload)
    } else {
        ensure!(body.is_empty(), "unexpected GET body");
        None
    };
    Ok((body, payload))
}

fn selector_ok(wire: &str, path: &str, body: &[u8], payload: &Value, model: &str) -> bool {
    serde_json::from_slice::<Selectors>(body).is_ok()
        && protocol::check_model(wire, path, payload, model).is_ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Validation {
    protocol: String,
    model: String,
    method: String,
    path: String,
    sse: bool,
    body: String,
}

fn validate(call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query
            && !call.node.is_empty()
            && call.node == call.local_node
            && call.instance == "default",
        "local validation only"
    );
    let v: Validation = serde_json::from_value(call.input.clone()).context("invalid request")?;
    let valid = matches!(
        (call.app.as_str(), v.protocol.as_str()),
        ("codex", "responses" | "anthropic" | "chat") | ("agy", "gemini")
    ) && decode(&v.method, &v.path, &v.body, &v.protocol, v.sse).is_ok_and(
        |(body, payload)| {
            payload
                .as_ref()
                .is_none_or(|p| selector_ok(&v.protocol, &v.path, &body, p, &v.model))
        },
    );
    Ok(json!({"valid":valid}))
}

fn invalid_request(ctx: &Context) -> Result<Value> {
    // No provider credential has been requested. Never reflect user input.
    const MESSAGE: &[u8] =
        br#"{"error":{"message":"Check the local proxy endpoint, JSON body and approved model."}}"#;
    ctx.emit(json!({"status":400,"sse":false}))?;
    ctx.emit(json!({"chunk":STANDARD.encode(MESSAGE)}))?;
    Ok(json!({"status":400}))
}

fn reject_filter(ctx: &Context, failure: filters::Failure) -> Result<Value> {
    // This is a pre-submission failure. Never expose the plugin's reply.
    const MESSAGE: &[u8] = br#"{"error":{"message":"Local proxy content processing stopped."}}"#;
    ctx.emit(json!({"status":failure.status,"sse":false}))?;
    ctx.emit(json!({"chunk":STANDARD.encode(MESSAGE)}))?;
    Ok(failure.report())
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    if call.capability == "gateway.validate" {
        return validate(call);
    }
    let req: Request =
        serde_json::from_value(call.input.clone()).context("invalid relay request")?;
    let wire = wire(call, &req)?;
    // Legacy relays sometimes set the SSE hint on a Responses request. It
    // only affects URL construction on Gemini.
    let sse = req.sse && (req.generation.is_some() || wire == "gemini");
    let (mut body, payload) = match decode(&req.method, &req.path, &req.body, wire, sse) {
        Ok(parts) => parts,
        Err(_) if req.generation.is_some() => return invalid_request(ctx),
        Err(error) => return Err(error),
    };
    let mut access = json!({"id":req.provider_id,"revision":req.revision});
    let mut event_filter = None;
    let local = if let Some(generation) = &req.generation {
        let route = ctx.call(
            "proxy.resolve",
            json!({"generation":generation, "provider_id":req.provider_id}),
        )?;
        ensure!(
            route["provider_id"] == req.provider_id
                && route["provider_revision"] == req.revision
                && route["protocol"] == wire
                && route["generation"] == *generation,
            "local proxy changed"
        );
        if let Some(payload) = &payload {
            let model = route["model"].as_str().context("no model")?;
            if !selector_ok(wire, &req.path, &body, payload, model) {
                return invalid_request(ctx);
            }
        }
        let chain = match filters::Chain::resolve(&route, ctx.resolutions(), wire) {
            Ok(chain) => chain,
            Err(failure) => return reject_filter(ctx, failure),
        };
        if let Some(model) = route["model"].as_str()
            && let Err(failure) = chain.transform(&req, wire, model, &mut body, |cap, input| {
                ctx.call(cap, input)
            })
        {
            return reject_filter(ctx, failure);
        }
        event_filter = chain.events(wire);
        access["proxy"] = route;
        true
    } else {
        access["gateway"] = json!(true);
        false
    };
    let metadata = ctx.call("provider.resolve", access.clone())?;
    ensure!(
        metadata["protocol"] == wire
            && metadata["app"] == call.app
            && metadata["id"] == req.provider_id
            && metadata["revision"] == req.revision,
        "unverified provider"
    );
    if local {
        let route = &access["proxy"];
        ensure!(
            metadata["custody"] == "local"
                && metadata["assigned"] == false
                && metadata["base_url"] == route["base_url"]
                && metadata["model"] == route["model"]
                && metadata["account_id"] == route["account_id"]
                && metadata["account_revision"] == route["account_revision"],
            "local provider changed"
        );
    }
    let secret = metadata["api_key"]
        .as_str()
        .context("missing authorization")?;
    let base = metadata["base_url"]
        .as_str()
        .context("missing upstream URL")?;
    let url = protocol::url(wire, base, &req.path, sse)?;
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(570))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none());
    let client = if local { builder.no_proxy() } else { builder }.build()?;
    let mut meter = None;
    let upstream = if let Some(payload) = payload {
        if !req.path.ends_with(":countTokens") {
            let target = meter::Target {
                provider: &req.provider_id,
                account: metadata["account_id"]
                    .as_str()
                    .context("missing account reference")?,
                revision: req.revision,
            };
            meter = Some(meter::Meter::new(wire, &req.path, &payload, target));
        }
        client
            .post(url)
            .header("content-type", "application/json")
            .body(body)
    } else {
        client.get(url)
    };
    let upstream = protocol::authorize(wire, upstream, secret)?;
    if let Some(m) = &meter {
        ctx.emit(json!({"pending_observation":m.provisional(None)}))?;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(response::forward(
            ctx,
            upstream,
            meter,
            local && req.allow_retry,
            event_filter,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_model_selectors_are_rejected() {
        for invalid in [
            r#"{"model":"wrong","model":"approved"}"#,
            r#"{"model":null,"model":"approved"}"#,
            r#"{"generateContentRequest":{"model":"bad","model":"good"}}"#,
            r#"{"generateContentRequest":{},"generate_content_request":{}}"#,
        ] {
            assert!(serde_json::from_str::<Selectors>(invalid).is_err());
        }
    }
}
