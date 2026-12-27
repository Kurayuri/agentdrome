//! Only a confirmed operation can obtain the pinned, custodian-local grant.
//! Keep URLs, remote errors, headers and unrelated response fields out of storage.
use super::*;
use reqwest::{blocking::Client, redirect::Policy};
use std::{
    collections::BTreeMap,
    io::Read,
    time::{Duration, Instant},
};
use url::Url;

fn endpoint(p: &Provider) -> Result<Url> {
    let mut url = Url::parse(&p.base_url)?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || (local && url.scheme() == "http"))
            && url.password().is_none()
            && url.username().is_empty()
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().contains('%')
            && !url.path().contains("//"),
        "模型请求需要安全的供应商地址"
    );
    let base = url.path().trim_end_matches('/');
    let path = match p.protocol.as_str() {
        "responses" | "chat" | "anthropic" => format!("{base}/models"),
        "gemini" if base.ends_with("/v1beta") || base.ends_with("/v1") => format!("{base}/models"),
        "gemini" => format!("{base}/v1beta/models"),
        _ => anyhow::bail!("当前协议不支持远程模型列表"),
    };
    url.set_path(&path);
    Ok(url)
}

fn parse(value: &Value, gemini: bool) -> Result<Model> {
    let id = if gemini { &value["name"] } else { &value["id"] };
    let model_id = id
        .as_str()
        .and_then(agentdrome_metrics::observed::model)
        .context("invalid model identifier")?;
    let mut capabilities = BTreeSet::new();
    let metadata = &value["capabilities"];
    for key in [
        "vision",
        "tools",
        "reasoning",
        "audio",
        "video",
        "json",
        "streaming",
        "text",
        "embeddings",
    ] {
        if metadata[key] == true
            || metadata
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == key))
        {
            capabilities.insert(key.to_owned());
        }
    }
    if let Some(methods) = value["supportedGenerationMethods"].as_array() {
        for key in [
            "generateContent",
            "countTokens",
            "embedContent",
            "batchGenerateContent",
            "createCachedContent",
        ] {
            if methods.iter().any(|v| v == key) {
                capabilities.insert(key.into());
            }
        }
    }
    let limit = |a: &str, b: &str| {
        value[a]
            .as_u64()
            .or_else(|| value[b].as_u64())
            .filter(|n| (1..=1_000_000_000).contains(n))
    };
    Ok(Model {
        model_id,
        capabilities,
        input_limit: limit("inputTokenLimit", "context_window"),
        output_limit: limit("outputTokenLimit", "max_output_tokens"),
    })
}

fn fetch(url: Url, key: &str, protocol: &str, probe: bool) -> Result<Vec<Model>, &'static str> {
    let gemini = protocol == "gemini";
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| "unavailable")?;
    let start = Instant::now();
    let mut found = BTreeMap::new();
    let mut next = None::<String>;
    let mut seen = BTreeSet::new();
    let mut remaining = 2 * 1024 * 1024u64;
    for _ in 0..16 {
        let mut page = url.clone();
        if let Some(token) = next.take() {
            if token.len() > 2048 || !seen.insert(token.clone()) {
                return Err("invalid_response");
            }
            page.query_pairs_mut().append_pair(
                match protocol {
                    "gemini" => "pageToken",
                    "anthropic" => "after_id",
                    _ => "after",
                },
                &token,
            );
        }
        let budget = Duration::from_secs(18)
            .checked_sub(start.elapsed())
            .ok_or("timeout")?;
        let request = client.get(page).timeout(budget);
        let result = match protocol {
            "gemini" => request.header("x-goog-api-key", key),
            "anthropic" => request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
            _ => request.bearer_auth(key),
        }
        .send()
        .map_err(|e| {
            if e.is_timeout() {
                "timeout"
            } else {
                "upstream_error"
            }
        })?;
        match result.status().as_u16() {
            200 => (),
            401 | 403 => return Err("auth_expired"),
            404 | 405 | 501 => return Err("unsupported"),
            408 | 504 => return Err("timeout"),
            429 => return Err("rate_limited"),
            _ => return Err("upstream_error"),
        }
        let mut body = Vec::new();
        let n = result
            .take(remaining + 1)
            .read_to_end(&mut body)
            .map_err(|_| "upstream_error")? as u64;
        remaining = remaining.checked_sub(n).ok_or("response_too_large")?;
        let document: Value = serde_json::from_slice(&body).map_err(|_| "invalid_response")?;
        let rows = document[if gemini { "models" } else { "data" }]
            .as_array()
            .ok_or("invalid_response")?;
        for row in rows {
            let model = parse(row, gemini).map_err(|_| "invalid_response")?;
            if model.model_id == key || (key.len() >= 8 && model.model_id.contains(key)) {
                return Err("invalid_response");
            }
            if let Some(previous) = found.insert(model.model_id.clone(), model.clone())
                && previous != model
            {
                return Err("invalid_response");
            }
        }
        if found.len() > 5000 {
            return Err("response_too_large");
        }
        if probe {
            break;
        }
        let token = if gemini {
            document["nextPageToken"].as_str()
        } else if document["has_more"] == true {
            Some(document["last_id"].as_str().ok_or("invalid_response")?)
        } else {
            None
        };
        next = token.filter(|s| !s.is_empty()).map(str::to_owned);
        if next.is_none() {
            break;
        }
    }
    if next.is_some() {
        return Err("response_too_large");
    }
    Ok(found.into_values().collect())
}

fn plan(call: &Call, directory: &Directory) -> Result<(Value, Url, u64)> {
    let p = directory.get(call)?;
    ensure!(
        !call.node.is_empty() && call.node == call.local_node && !p.assigned,
        "请在密钥托管端检查供应商"
    );
    let account = directory
        .authorized(p, call)
        .context("该供应商不支持模型发现或账号未授权")?;
    let url = endpoint(p)?;
    let preview = json!({"app":p.app,"provider_id":p.id,"provider_revision":p.revision,
        "account_id":p.account_id,"account_revision":account,"protocol":p.protocol,"name":p.name,
        "method":"GET","endpoint":url.as_str(),"network":true,"inference":false,
        "update_catalog":call.capability=="model.discover",
        "message":"仅向此供应商提交授权的模型列表查询。不会调用模型生成内容。"});
    Ok((preview, url, account))
}

pub fn run(ctx: &mut Context, call: &Call, directory: &Directory) -> Result<Value> {
    let p = directory.get(call)?;
    let (preview, url, account) = plan(call, directory)?;
    if call.phase == Phase::Preview {
        return Ok(preview);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&preview),
        "授权或目标已改变，请重新确认"
    );
    let grant = ctx.call(
        "provider.discovery",
        json!({"provider_id":p.id,"provider_revision":p.revision,
        "account_id":p.account_id,"account_revision":account}),
    )?;
    ensure!(
        grant["base_url"] == p.base_url && grant["protocol"] == p.protocol,
        "供应商配置已改变"
    );
    let key = grant["api_key"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("账号未授权")?;
    let start = Instant::now();
    let probe = call.capability == "provider.probe";
    let models = fetch(url, key, &p.protocol, probe);
    let elapsed = start.elapsed().as_millis();
    let mut row = json!({"provider_id":p.id,"latency_ms":elapsed,"inference":false});
    if Directory::read(ctx)
        .and_then(|d| plan(call, &d))
        .is_ok_and(|(after, _, _)| after == preview)
    {
        match models {
            Ok(models) => {
                if !probe {
                    row["checked_at"] = json!(store::save(ctx.data_dir(), p, account, &models)?);
                    row["models"] = json!(models.len());
                }
                row["status"] = json!("ok");
            }
            Err(reason) => row["status"] = json!(reason),
        }
    } else {
        row["status"] = json!("binding_changed");
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keep_vendor_ids_without_importing_unknown_response_fields() {
        let model = parse(
            &json!({"name":"models/demo","supportedGenerationMethods":["generateContent","other"],
            "inputTokenLimit":10000,"description":"private","capabilities":{"vision":true}}),
            true,
        )
        .unwrap();
        assert_eq!(model.model_id, "models/demo");
        assert_eq!(model.input_limit, Some(10000));
        assert!(model.capabilities.contains("vision"));
        assert!(!model.capabilities.contains("other"));
        assert!(!json!(model).to_string().contains("private"));
        assert!(parse(&json!({"id":"https://invalid/?key=private"}), false).is_err());
    }
}
