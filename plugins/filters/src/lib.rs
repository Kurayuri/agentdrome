//! Three independently installed, one-shot gateway filters. No callbacks,
//! file access, upstream requests, logging or persistent content.
mod event;
mod payload;

use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility, serve};
use anyhow::{Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

const REQUEST_LIMIT: usize = 4 * 1024 * 1024;
const EVENT_LIMIT: usize = 256 * 1024;
const REJECTED: &str = "网关过滤器拒绝了无效或不支持的输入";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Store,
    Metadata,
    Events,
}

impl Stage {
    fn capability(self) -> &'static str {
        match self {
            Self::Store => "gateway.filter.request",
            Self::Metadata => "gateway.filter.privacy",
            Self::Events => "gateway.filter.event",
        }
    }

    fn limit(self) -> usize {
        if self == Self::Events {
            EVENT_LIMIT
        } else {
            REQUEST_LIMIT
        }
    }

    fn manifest(self) -> Manifest {
        let (id, title, description) = match self {
            Self::Store => (
                "filter-store",
                "关闭上游请求存储",
                "读取本机 Responses 或 Chat 请求，只将顶层 store 设为 false。",
            ),
            Self::Metadata => (
                "filter-metadata",
                "移除请求元数据",
                "读取本机请求，清除顶层 metadata 中除 user_id 和 safety_identifier 以外的字段。",
            ),
            Self::Events => (
                "filter-events",
                "校验流式事件",
                "读取本机完整 SSE 事件，数据格式不符时停止流。",
            ),
        };
        let protocols: &[&str] = if self == Self::Store {
            &["responses", "chat"]
        } else {
            &["responses", "chat", "anthropic", "gemini"]
        };
        let version = json!({"type":"integer","const":1});
        let body = json!({"type":"string","contentEncoding":"base64",
            "maxLength":self.limit().div_ceil(3)*4});
        let input = json!({"type":"object","additionalProperties":false,
            "required":["version","protocol","body"],
            "properties":{"version":version,"protocol":{"type":"string","enum":protocols},"body":body}});
        let (field, schema) = if self == Self::Events {
            ("allow", json!({"type":"boolean"}))
        } else {
            ("body", body)
        };
        let output = json!({"type":"object","additionalProperties":false,
            "required":["version",field],"properties":{"version":version,(field):schema}});
        let mut manifest = Manifest::new(id, title, description)
            .app("codex")
            .instance("default")
            .permission("model-content")
            .capability(
                Capability::new(self.capability(), title, Effect::Read)
                    .visibility(Visibility::Private)
                    .description(description)
                    .input(input)
                    .output(output),
            );
        if self != Self::Store {
            manifest = manifest.app("agy");
        }
        manifest
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input<'a> {
    version: u8,
    protocol: &'a str,
    body: &'a str,
}

fn apply(stage: Stage, call: &Call) -> Option<Value> {
    if call.capability != stage.capability()
        || call.phase != Phase::Query
        || call.instance != "default"
        || call.local_node.is_empty()
        || call.node != call.local_node
        || call.preview.is_some()
        || !call.input.is_object()
    {
        return None;
    }
    let input = Input::deserialize(&call.input).ok()?;
    let supported = match (call.app.as_str(), input.protocol) {
        ("codex", "responses" | "chat") => true,
        ("codex", "anthropic") | ("agy", "gemini") => stage != Stage::Store,
        _ => false,
    };
    if !supported || input.version != 1 || input.body.len() > stage.limit().div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(input.body).ok()?;
    if bytes.len() > stage.limit() {
        return None;
    }
    if stage == Stage::Events {
        return Some(json!({"version":1,"allow":event::allow(&bytes)}));
    }
    let result = payload::transform(&bytes, stage)?;
    (result.len() <= REQUEST_LIMIT).then(|| json!({"version":1,"body":STANDARD.encode(result)}))
}

pub fn run(stage: Stage) -> Result<()> {
    // Never expose a parser error, input fragment, or provider message.
    serve(stage.manifest(), |_, call| {
        apply(stage, call).ok_or_else(|| anyhow!(REJECTED))
    })
    .map_err(|_| anyhow!("网关过滤器通信失败"))
}

#[cfg(test)]
mod tests;
