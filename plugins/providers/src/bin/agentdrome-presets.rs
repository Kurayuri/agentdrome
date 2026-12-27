//! Presets are inert form defaults. Choosing one never assigns an account,
//! selects a model for the user or opens a client connection.
use agentdrome_native_spec::{ADAPTERS, Api};
use agentdrome_plugin_sdk::{Capability, Effect, Manifest, serve};
use anyhow::{Result, ensure};
use serde_json::json;

fn main() -> Result<()> {
    serve(
        Manifest::new("presets", "供应商预设", "本地表单模板，无需访问凭据或网络").capability(
            Capability::new("provider.presets", "供应商预设", Effect::Read)
                .input(json!({"type":"object","additionalProperties":false}))
                .output(json!({"type":"object","required":["presets"]})),
        ),
        |_, call| {
            ensure!(
                call.capability == "provider.presets",
                "unknown preset operation"
            );
            let mut presets = Vec::new();
            for adapter in ADAPTERS {
                let app = adapter.app;
                if !call.app.is_empty() && call.app != app {
                    continue;
                }
                let label = match app {
                    "codex" => "Codex 订阅",
                    "agy" => "Antigravity 订阅",
                    _ => app,
                };
                presets.push(json!({"name":label,"app":app,"protocol":"native","base_url":""}));
                if let Some(api) = adapter.direct {
                    let name = match api {
                        Api::ResponsesHelper => "OpenAI Responses",
                        Api::GeminiEnvironment => "Gemini API",
                    };
                    let protocol = api.protocol();
                    let base_url = agentdrome_providers::default_endpoint(api)?;
                    presets.push(
                        json!({"name":name,"app":app,"protocol":protocol,"base_url":base_url}),
                    );
                }
            }
            Ok(json!({"presets":presets}))
        },
    )
}
