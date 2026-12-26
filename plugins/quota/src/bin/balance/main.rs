//! Isolated, opt-in read-only billing client. Only this executable receives
//! the narrowly scoped provider.balance grant. Never return HTTP bodies,
//! headers, remote errors, or the configured URL to the dispatcher.
mod parse;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use agentdrome_quota::{BalanceRequest, billing_url};
use anyhow::{Result, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

fn main() -> Result<()> {
    serve(
        Manifest::new("balance", "供应商余额", "查询明确启用的只读余额接口")
            .app("codex").app("agy").instance("default")
            .requires("provider.balance")
            .permission("network")
            .capability(
                Capability::new("quota.balance", "查询指定供应商余额", Effect::Refresh)
                    .visibility(Visibility::Private)
                    .input(json!({"type":"object","additionalProperties":false,
                        "required":["provider_id","provider_revision","account_id","account_revision","balance_method"],
                        "properties":{"provider_id":{"type":"string"},"provider_revision":{"type":"integer","minimum":1},
                        "account_id":{"type":"string"},"account_revision":{"type":"integer","minimum":1},
                        "balance_method":{"type":"string","enum":["credit_grants","deepseek"]}}}))
                    .output(json!({"type":"object","required":["status","metrics"]})),
            ),
        handle,
    )
}

fn failure(status: &str) -> Value {
    json!({"status":status,"metrics":[]})
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        call.capability == "quota.balance" && call.phase == Phase::Apply,
        "invalid balance request"
    );
    let request: BalanceRequest = serde_json::from_value(call.input.clone())?;
    let Ok(authorized) = ctx.call("provider.balance", json!(request)) else {
        return Ok(failure("unavailable"));
    };
    let method = &request.balance_method;
    let Some(key) = authorized["api_key"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(failure("auth_expired"));
    };
    let Ok(url) = billing_url(method, authorized["base_url"].as_str().unwrap_or_default()) else {
        return Ok(failure("unsupported"));
    };
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()?;
    let response = match client.get(url).bearer_auth(key).send() {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Ok(failure("timeout")),
        Err(_) => return Ok(failure("upstream_error")),
    };
    match response.status().as_u16() {
        200 => (),
        401 | 403 => return Ok(failure("auth_expired")),
        404 | 405 | 501 => return Ok(failure("unsupported")),
        408 | 504 => return Ok(failure("timeout")),
        429 => return Ok(failure("rate_limited")),
        _ => return Ok(failure("upstream_error")),
    }
    const MAX: u64 = 64 * 1024;
    let mut data = Vec::new();
    if let Err(error) = response.take(MAX + 1).read_to_end(&mut data) {
        return Ok(failure(if error.kind() == std::io::ErrorKind::TimedOut {
            "timeout"
        } else {
            "upstream_error"
        }));
    }
    if data.len() as u64 > MAX {
        return Ok(failure("invalid_response"));
    }
    Ok(match parse::metrics(method, &data) {
        Ok(metrics) => json!({"status":"ok","metrics":metrics}),
        Err(_) => failure("invalid_response"),
    })
}
