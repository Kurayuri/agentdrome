//! A whitelist projection into the public catalog vocabulary. No raw settings,
//! original account IDs, upstream errors or authentication blobs cross IPC.
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Serialize)]
pub struct Record {
    pub id: String,
    pub name: String,
    pub app: String,
    #[serde(flatten)]
    pub fields: Fields,
}

// A separate shape keeps the private account.import input limited to the
// four allowed fields even as provider catalogs gain additional properties.
#[derive(Clone, Serialize)]
#[serde(untagged)]
pub enum Fields {
    Provider {
        protocol: &'static str,
        model: String,
        base_url: String,
    },
    Account {
        kind: &'static str,
    },
}

#[derive(Serialize)]
pub struct Item {
    #[serde(flatten)]
    pub record: Record,
    pub decision: &'static str,
    pub status: &'static str,
    pub reason: &'static str,
}

type Mapped<T> = Result<T, &'static str>;

pub fn stable_id(namespace: &[u8], app: &str, source: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(namespace);
    hash.update(app.as_bytes());
    hash.update([0]);
    hash.update(source.as_bytes());
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash.finalize()[..16]);
    // RFC 9562 application-defined UUIDv8.
    id[6] = (id[6] & 15) | 0x80;
    id[8] = (id[8] & 63) | 0x80;
    Uuid::from_bytes(id).to_string()
}

pub fn text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && !value.chars().any(char::is_control)
        && !["Bearer ", "AIza", "eyJ"]
            .iter()
            .any(|prefix| value.contains(prefix))
        && !value
            .match_indices("sk-")
            .any(|(idx, _)| idx == 0 || !value.as_bytes()[idx - 1].is_ascii_alphanumeric())
}

fn endpoint(raw: &str) -> Mapped<String> {
    let url = Url::parse(raw).map_err(|_| "供应商地址无效")?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !(url.scheme() == "https" || url.scheme() == "http" && local)
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.len() > 2048
        || raw.chars().any(char::is_control)
        || !url
            .path()
            .split('/')
            .all(|part| part.is_empty() || text(part))
    {
        return Err("地址可能包含凭据或使用远程明文 HTTP");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn codex(v: &Value) -> Mapped<(&'static str, String, String)> {
    if !matches!(
        v["api_format"].as_str(),
        None | Some("" | "openai_responses" | "responses")
    ) {
        return Err("需要协议转换，无法作为 Responses 直接使用");
    }
    if matches!(
        v["provider_type"].as_str(),
        Some("github_copilot" | "xai_oauth")
    ) {
        return Err("需要专属认证适配器");
    }
    let config = v["config"]
        .as_str()
        .ok_or("缺少 Codex TOML")?
        .parse::<toml::Table>()
        .map_err(|_| "Codex TOML 无效")?;
    let model = config
        .get("model")
        .and_then(toml::Value::as_str)
        .ok_or("缺少默认模型")?;
    let alias = config
        .get("model_provider")
        .and_then(toml::Value::as_str)
        .unwrap_or("openai");
    let route = config.get("model_providers").and_then(|m| m.get(alias));
    if alias != "openai" && route.is_none() {
        return Err("找不到当前模型供应商定义");
    }
    if v["catalog"] == 1 || config.contains_key("model_catalog_json") {
        return Err("依赖自定义模型目录");
    }
    let field = |key: &str| route.and_then(|r| r.get(key));
    if field("wire_api")
        .and_then(toml::Value::as_str)
        .is_some_and(|s| s != "responses")
    {
        return Err("上游协议不是 Responses");
    }
    if ["auth", "http_headers", "env_http_headers", "query_params"]
        .iter()
        .any(|key| field(key).is_some())
    {
        return Err("依赖额外请求头、参数或认证命令");
    }
    let native =
        v["provider_type"] == "codex_oauth" || v["auth_mode"] == "chatgpt" || v["tokens"] == 1;
    let key = v["api_key"] == 1
        || field("env_key").is_some()
        || field("experimental_bearer_token").is_some();
    let base = field("base_url")
        .or_else(|| config.get("openai_base_url"))
        .and_then(toml::Value::as_str);
    if native || !key && alias == "openai" && base.is_none() {
        if key || alias != "openai" || base.is_some() {
            return Err("原生登录与自定义路由冲突");
        }
        return Ok(("native", model.into(), String::new()));
    }
    if field("requires_openai_auth").and_then(toml::Value::as_bool) == Some(true) {
        return Err("自定义路由依赖原生登录");
    }
    let base = match (base, alias) {
        (Some(base), _) => base,
        (None, "openai") => "https://api.openai.com/v1",
        _ => return Err("缺少自定义 Responses 地址"),
    };
    Ok(("responses", model.into(), endpoint(base)?))
}

fn agy(v: &Value) -> Mapped<(&'static str, String, String)> {
    let model = v
        .pointer("/config/model/name")
        .and_then(Value::as_str)
        .or_else(|| v["config"]["model"].as_str())
        .or_else(|| v["gemini_model"].as_str())
        .ok_or("缺少默认模型")?;
    let base = v["gemini_url"].as_str().filter(|s| !s.is_empty());
    let provider = v["config"]["modelProvider"].as_str().unwrap_or_default();
    if !matches!(provider, "" | "gemini") {
        return Err("不支持的 Antigravity 模型供应商");
    }
    if v["gemini_key"] == 1 || provider == "gemini" {
        let url = base.unwrap_or("https://generativelanguage.googleapis.com");
        Ok(("gemini", model.into(), endpoint(url)?))
    } else if base.is_none() {
        Ok(("native", model.into(), String::new()))
    } else {
        Err("自定义地址缺少明确的 Gemini 密钥模式")
    }
}

pub fn map_row(app: &str, id: &str, name: &str, selected: Option<&str>) -> Item {
    let mut record = Record {
        id: stable_id(b"agentdrome/cc-switch/providers/v1\0", app, id),
        name: if name.len() <= 128 && text(name) {
            name.into()
        } else {
            String::new()
        },
        app: if matches!(app, "codex" | "agy") {
            app.into()
        } else {
            "other".into()
        },
        fields: Fields::Provider {
            protocol: "",
            model: String::new(),
            base_url: String::new(),
        },
    };
    let translate = || {
        if id.trim().is_empty() || !text(name) || name.len() > 128 {
            return Err("无效标识或名称可能含凭据");
        }
        let value: Value = serde_json::from_str(selected.ok_or("配置无效或超过大小限制")?)
            .map_err(|_| "无法解析配置")?;
        let route = match app {
            "codex" => codex(&value)?,
            "agy" => agy(&value)?,
            _ => return Err("应用暂未支持"),
        };
        if !text(&route.1) {
            return Err("无效模型名");
        }
        Ok(route)
    };
    match translate() {
        Ok((protocol, model, url)) => {
            record.fields = Fields::Provider {
                protocol,
                model,
                base_url: url,
            };
            Item {
                record,
                status: "matched",
                decision: "create",
                reason: if protocol == "native" {
                    "在本机通过官方客户端重新登录"
                } else {
                    "在账号管理中重新设置 API Key"
                },
            }
        }
        Err(reason) => Item {
            record,
            status: "skipped",
            decision: "incompatible",
            reason,
        },
    }
}
