//! Presets are inert form defaults. Choosing one never assigns an account,
//! selects a model for the user or opens a client connection.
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
            let presets = [
                ("Codex 订阅", "codex", "native", ""),
                (
                    "OpenAI Responses",
                    "codex",
                    "responses",
                    "https://api.openai.com/v1",
                ),
                ("Antigravity 订阅", "agy", "native", ""),
                (
                    "Gemini API",
                    "agy",
                    "gemini",
                    "https://generativelanguage.googleapis.com",
                ),
            ]
            .into_iter()
            .filter(|(_, app, _, _)| call.app.is_empty() || call.app == *app)
            .map(|(name, app, protocol, base_url)| {
                json!({
                    "name":name,"app":app,"protocol":protocol,"base_url":base_url
                })
            })
            .collect::<Vec<_>>();
            Ok(json!({"presets":presets}))
        },
    )
}
