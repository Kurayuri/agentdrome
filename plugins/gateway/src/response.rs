//! Forward one request with backpressure. Error bodies are inspected locally
//! within a separate budget, and never enter a public frame.
mod events;
mod rejection;
use super::{filters::EventFilter, meter::Meter};
use agentdrome_plugin_sdk::Context;
use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{RequestBuilder, Response};
use serde_json::{Value, json};
use std::time::Duration;

const ERROR_LIMIT: usize = 64 * 1024;
const ERROR_DEADLINE: Duration = Duration::from_millis(750);
const REJECTION: &[u8] = br#"{"error":{"message":"Upstream rejected the request"}}"#;

fn media_type(response: &Response) -> &str {
    response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or_default()
        .trim()
}

async fn error_body(response: &mut Response) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|n| n > ERROR_LIMIT as u64)
    {
        return None;
    }
    // Parse only after a clean EOF. Never treat a prefix of a truncated,
    // oversized or stalled response as a complete provider measurement.
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > ERROR_LIMIT - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

async fn reject(
    ctx: &Context,
    mut response: Response,
    meter: Option<Meter>,
    stream: bool,
    allow_retry: bool,
) -> Result<Value> {
    let status = response.status();
    let code = status.as_u16();
    let mut rejected = false;
    if let Some(mut m) = meter {
        // A disconnect while inspecting the error must still count as a
        // rejection, even if we never see a usable response body.
        ctx.emit(json!({"pending_observation":m.failed(Some(code))}))?;
        let mime = media_type(&response).to_ascii_lowercase();
        if (stream || mime == "application/json" || mime.ends_with("+json"))
            && let Ok(Some(body)) =
                tokio::time::timeout(ERROR_DEADLINE, error_body(&mut response)).await
        {
            rejected = allow_retry && code == 429 && !stream && rejection::explicit(&body);
            m.append(&body, stream);
        }
        ctx.emit(json!({"observation":m.finish(code,stream)}))?;
    }
    if rejected {
        return Ok(json!({"status":code,"disposition":"rejected"}));
    }
    let public_status = if status.is_client_error() || status.is_server_error() {
        code
    } else {
        502
    };
    ctx.emit(json!({"status":public_status,"sse":false}))?;
    ctx.emit(json!({"chunk":STANDARD.encode(REJECTION)}))?;
    Ok(json!({"status":public_status}))
}

fn observe(
    ctx: &Context,
    meter: &mut Option<Meter>,
    part: &[u8],
    code: u16,
    stream: bool,
    end: bool,
) -> Result<()> {
    if let Some(m) = meter {
        m.append(part, stream);
        // Commit upstream usage before the application can disconnect or
        // an event handler can reject the terminal block.
        if m.terminal() || end {
            let record = meter.take().expect("active meter").finish(code, stream);
            ctx.emit(json!({"observation":record}))?;
        } else if m.changed() {
            ctx.emit(json!({"pending_observation":m.provisional(Some(code))}))?;
        }
    }
    Ok(())
}

pub(super) async fn forward(
    ctx: &mut Context,
    upstream: RequestBuilder,
    mut meter: Option<Meter>,
    allow_retry: bool,
    event_filter: Option<EventFilter>,
) -> Result<Value> {
    let mut response = match upstream.send().await {
        Ok(response) => response,
        Err(error) => {
            if let Some(m) = meter {
                ctx.emit(json!({"observation":m.failed(None)}))?;
            }
            // The local client has no redirects, proxies or transport
            // retries. Timeout and post-connect I/O errors remain unknown.
            if allow_retry && error.is_connect() && !error.is_timeout() {
                return Ok(json!({"status":502,"disposition":"unsubmitted"}));
            }
            bail!("upstream request failed");
        }
    };
    let status = response.status();
    let code = status.as_u16();
    let stream = media_type(&response).eq_ignore_ascii_case("text/event-stream");
    if !status.is_success() {
        return reject(ctx, response, meter, stream, allow_retry).await;
    }
    if let Some(m) = &meter {
        ctx.emit(json!({"pending_observation":m.provisional(Some(code))}))?;
    }
    ctx.emit(json!({"status":code,"sse":stream}))?;
    if stream && let Some(filter) = event_filter {
        return events::forward(ctx, response, meter, filter).await;
    }
    let length = response.content_length();
    let mut received = 0u64;
    loop {
        let chunk = match response.chunk().await {
            Ok(None) => break,
            Ok(Some(bytes)) => bytes,
            Err(_) => {
                if let Some(m) = meter {
                    ctx.emit(json!({"observation":m.failed(Some(code))}))?;
                }
                bail!("upstream stream interrupted");
            }
        };
        for part in chunk.chunks(16 * 1024) {
            received += part.len() as u64;
            observe(
                ctx,
                &mut meter,
                part,
                code,
                stream,
                length == Some(received),
            )?;
            ctx.emit(json!({"chunk":STANDARD.encode(part)}))?;
        }
    }
    if let Some(m) = meter {
        ctx.emit(json!({"observation":m.finish(code,stream)}))?;
    }
    Ok(json!({"status":code}))
}
