//! The only mode supported here is direct forwarding with a hub-held API key.
//! No request replay, session translation, or implicit provider fallback.
mod meter;
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, Role, Visibility, serve};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    provider_id: String,
    revision: u64,
    method: String,
    path: String,
    sse: bool,
    body: String,
}

fn target(app: &str, method: &str, path: &str) -> Result<&'static str> {
    let allowed = match app {
        "codex" => match (method, path) {
            ("POST", "v1/responses" | "v1/responses/compact") | ("GET", "v1/models") => {
                Some("responses")
            }
            _ => None,
        },
        "agy" => {
            let permitted = (method == "GET" && matches!(path, "v1beta/models" | "v1/models"))
                || (method == "POST"
                    && path.split_once("/models/").is_some_and(|(version, item)| {
                        matches!(version, "v1" | "v1beta")
                            && item.split_once(':').is_some_and(|(model, action)| {
                                !model.is_empty()
                                    && !model.contains("..")
                                    && model
                                        .bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                                    && matches!(
                                        action,
                                        "generateContent" | "streamGenerateContent" | "countTokens"
                                    )
                            })
                    }));
            permitted.then_some("gemini")
        }
        _ => None,
    };
    allowed.context("unsupported gateway endpoint")
}
fn main() -> Result<()> {
    serve(
        Manifest::new(
            "gateway",
            "中心转发",
            "按节点授权的 Responses 和 Gemini API 转发",
        )
        .requires("provider.resolve")
        .permission("network")
        .capability(
            Capability::new("gateway.forward", "转发请求", Effect::Write)
                .visibility(Visibility::Private),
        ),
        handle,
    )
}
fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.role == Role::Hub && call.capability == "gateway.forward",
        "requires a hub"
    );
    let req: Request =
        serde_json::from_value(call.input.clone()).context("invalid relay request")?;
    let protocol = target(&call.app, &req.method, &req.path)?;
    let metadata = ctx.call(
        "provider.resolve",
        json!({"id":req.provider_id,"revision":req.revision,"gateway":true}),
    )?;
    ensure!(
        metadata["protocol"] == protocol && metadata["app"] == call.app,
        "unsupported protocol"
    );
    let secret = metadata["api_key"]
        .as_str()
        .context("missing authorization")?;
    let base = metadata["base_url"]
        .as_str()
        .context("missing upstream URL")?;
    let rest = if protocol == "responses" {
        req.path.strip_prefix("v1/").unwrap_or(&req.path)
    } else {
        &req.path
    };
    let mut url = url::Url::parse(&format!("{}/{rest}", base.trim_end_matches('/')))?;
    if req.sse && protocol == "gemini" {
        url.set_query(Some("alt=sse"))
    }
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(570))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut meter = None;
    let mut upstream = if req.method == "POST" {
        let body = STANDARD
            .decode(&req.body)
            .context("invalid request encoding")?;
        let payload: Value = serde_json::from_slice(&body).context("invalid JSON payload")?;
        ensure!(payload.is_object(), "invalid JSON payload");
        if !req.path.ends_with(":countTokens") {
            meter = Some(meter::Meter::new(protocol, &req.path, &payload));
        }
        client
            .post(url)
            .header("content-type", "application/json")
            .body(body)
    } else {
        client.get(url)
    };
    upstream = if protocol == "responses" {
        upstream.bearer_auth(secret)
    } else {
        upstream.header("x-goog-api-key", secret)
    };
    let mut response = upstream
        .send()
        .map_err(|_| anyhow::anyhow!("upstream request failed"))?;
    let status = response.status();
    let stream = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    if !status.is_success() {
        ctx.emit(json!({"status":if status.is_client_error()||status.is_server_error(){status.as_u16()}else{502u16},"sse":false}))?;
        ctx.emit(json!({"chunk":STANDARD.encode(br#"{"error":{"message":"Upstream rejected the request"}}"#)}))?;
    } else {
        ctx.emit(json!({"status":status.as_u16(),"sse":stream}))?;
        let mut buf = [0; 16384];
        loop {
            let read = response
                .read(&mut buf)
                .context("upstream stream interrupted")?;
            if read == 0 {
                break;
            }
            if let Some(m) = &mut meter {
                m.append(&buf[..read], stream);
            }
            // Some clients close immediately after consuming the terminal
            // event. Submit its counters before publishing the last bytes.
            if meter.as_ref().is_some_and(meter::Meter::terminal)
                && let Some(record) = meter
                    .take()
                    .and_then(|m| m.finish(&req.provider_id, status.as_u16(), stream))
            {
                ctx.emit(json!({"observation":record}))?;
            }
            ctx.emit(json!({"chunk":STANDARD.encode(&buf[..read])}))?;
        }
    }
    if let Some(record) = meter.and_then(|m| m.finish(&req.provider_id, status.as_u16(), stream)) {
        ctx.emit(json!({"observation":record}))?;
    }
    Ok(json!({"status":status.as_u16()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_are_scoped() {
        assert!(target("codex", "POST", "v1/responses").is_ok());
        assert!(
            target(
                "agy",
                "POST",
                "v1beta/models/gemini-2.0:streamGenerateContent"
            )
            .is_ok()
        );
        for path in [
            "v1/models/../x:generateContent",
            "v1beta/models/..:generateContent",
            "v1/models/model:delete",
            "v1/models/https://example.com:generateContent",
        ] {
            assert!(target("agy", "POST", path).is_err());
        }
        assert!(target("codex", "GET", "v1/responses").is_err());
    }
}
