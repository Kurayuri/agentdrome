//! Only change the default for future threads. The app-server owns config.toml.
mod recovery;
use super::{daemon::Daemon, rpc::Rpc};
use agentdrome_agent_adapter::{profile::Native, provider::Provider, selection, transcripts};
use agentdrome_plugin_sdk::{Call, Context, Phase};
use anyhow::{Context as _, Result, ensure};
pub use recovery::{rollback, validate_patch};
use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

struct Plan {
    alias: String,
    edits: Vec<Value>,
    layer: Value,
}

pub fn launch(ctx: &mut Context) -> Result<Value> {
    let Some(provider) = Provider::active(ctx, "codex")? else {
        return Ok(json!({"mode":"default"}));
    };
    let plan = Native::for_provider(ctx, &provider)?.launch_with(&provider);
    transcripts::launch(ctx, "codex", plan, Some(&provider))
}

pub fn activate(ctx: &mut Context, call: &Call) -> Result<Value> {
    let provider = Provider::read(ctx, call)?;
    if provider.protocol == "native" {
        let profile = Native::for_provider(ctx, &provider)?;
        let mut preview = provider.summary("managed_cli", "preview");
        selection::describe(ctx, &mut preview, Some(&provider))?;
        preview["account_id"] = json!(provider.account_id);
        preview["command"] = json!("agentdrome launch codex");
        preview["login"] = profile.login("codex")["command"].clone();
        preview["message"] = json!(
            "通过独立 CODEX_HOME 启动，首次使用请在本机登录。普通交互启动时指定所选模型，现有 daemon 与桌面会话保持原登录。"
        );
        if call.phase == Phase::Preview {
            return Ok(preview);
        }
        let backup = selection::save(ctx, call, &preview, Some(&provider), None)?;
        preview["backup_id"] = json!(backup);
        provider.bind(ctx.data_dir())?;
        preview["status"] = json!("verified");
        return Ok(preview);
    }
    let (mut client, version) = Daemon::installed().connect()?;
    let plan = Plan::prepare(
        &mut client,
        &provider,
        version.as_deref(),
        ctx.host_path(),
        ctx.home_dir(),
    )?;
    let mut preview = provider.summary("new_threads", "preview");
    let patch = recovery::Patch::capture(ctx, &plan)?;
    selection::describe(ctx, &mut preview, None)?;
    preview["changes"] = patch.diff();
    preview["model_provider"] = json!(plan.alias);
    preview["config_revision"] = plan.layer["version"].clone();
    preview["command"] = json!("agentdrome launch codex");
    preview["message"] =
        json!("更新新会话的默认路由，取消受管 CLI 的原生账号选择。已有会话保持原路由。");
    if matches!(call.phase, Phase::Preview) {
        return Ok(preview);
    }
    let backup = selection::save(ctx, call, &preview, None, Some(json!(patch)))?;
    preview["backup_id"] = json!(backup);
    plan.apply(&mut client)?;
    Provider::unbind(ctx.data_dir()).context("Codex 已更新，但未能清除受管 CLI 选择")?;
    preview["status"] = json!("verified");
    // The app-server confirmed the write. Never invite a second write just
    // because attribution for future, matching transcript aliases is unavailable.
    if transcripts::route(ctx.data_dir(), &provider, &plan.alias).is_err() {
        preview["warnings"] = json!(["transcript_binding_unavailable"]);
    }
    preview.as_object_mut().unwrap().remove("config_revision");
    Ok(preview)
}

fn edit(key: &str, value: Value) -> Value {
    json!({"keyPath":key,"value":value,"mergeStrategy":"replace"})
}

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Object(items) => !items.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

fn get<'a>(data: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(data, |v, key| &v[key])
}

/// The server expands omitted defaults on read. Check every submitted field.
fn matches(actual: &Value, expected: &Value) -> bool {
    match expected {
        Value::Object(items) => items
            .iter()
            .all(|(key, value)| matches(&actual[key], value)),
        _ => actual == expected,
    }
}

impl Plan {
    fn prepare(
        client: &mut impl Rpc,
        provider: &Provider,
        version: Option<&str>,
        host: &Path,
        home: &Path,
    ) -> Result<Self> {
        let mut edits = Vec::new();
        let alias = match provider.protocol.as_str() {
            "responses" => {
                // rust-v0.118.0 introduced ModelProviderAuthInfo in config.schema.json.
                let supported = version
                    .and_then(|s| Version::parse(s.trim_start_matches('v')).ok())
                    .is_some_and(|v| v >= Version::new(0, 118, 0));
                ensure!(
                    supported,
                    "Codex app-server 0.118.0+ is required for provider auth.command"
                );
                ensure!(
                    host.is_absolute() && home.is_absolute(),
                    "Agentdrome requires absolute executable and home paths"
                );
                ensure!(!provider.base_url.is_empty(), "missing Responses endpoint");
                let hash = format!("{:x}", Sha256::digest(provider.id.as_bytes()));
                let alias = format!("agentdrome_{}", &hash[..20]);
                let definition = json!({"name":provider.name,"wire_api":"responses","base_url":provider.base_url,
                    "auth":{"command":host,"cwd":home,"args":["--home",home,"credential","--app","codex",
                        "--provider",provider.id,"--revision",provider.revision.to_string()]}});
                edits.push(edit(&format!("model_providers.{alias}"), definition));
                alias
            }
            _ => anyhow::bail!("Codex daemon requires a Responses provider"),
        };
        edits.push(edit("model_provider", json!(alias)));
        edits.push(edit("model", json!(provider.model)));

        let layer = Self::writable_layer(client, &edits)?;
        Ok(Self {
            alias,
            edits,
            layer,
        })
    }

    fn writable_layer(client: &mut impl Rpc, edits: &[Value]) -> Result<Value> {
        let snapshot = client.request("config/read", json!({"includeLayers":true}))?;
        let layers = snapshot["layers"]
            .as_array()
            .context("Codex did not expose config layers")?;
        let mut user = None;
        for layer in layers.iter().filter(|v| v["disabledReason"].is_null()) {
            let name = &layer["name"];
            match name["type"].as_str() {
                Some("user") if name["profile"].is_null() => {
                    ensure!(user.is_none(), "ambiguous Codex user layer");
                    user = Some(layer);
                }
                Some(
                    "project"
                    | "user"
                    | "sessionFlags"
                    | "legacyManagedConfigTomlFromFile"
                    | "legacyManagedConfigTomlFromMdm",
                ) => {
                    for change in edits {
                        let current = get(&layer["config"], change["keyPath"].as_str().unwrap());
                        ensure!(
                            current.is_null() || current == &change["value"],
                            "a higher Codex layer conflicts with the provider"
                        );
                    }
                }
                _ => (),
            }
        }
        let layer = user
            .context("cannot find writable Codex user layer")?
            .clone();
        ensure!(
            layer["name"]["file"]
                .as_str()
                .is_some_and(|file| Path::new(file).is_absolute())
                && layer["version"].as_str().is_some_and(|s| !s.is_empty()),
            "Codex omitted its writable layer or version"
        );
        let config = &snapshot["config"];
        ensure!(
            config.is_object() && config["model_catalog_json"].is_null(),
            "cannot verify the provider against this model catalog"
        );
        let requirements = client.request("configRequirements/read", json!({}))?;
        let policy = &requirements["requirements"];
        ensure!(
            policy["model_provider"].is_null() || policy["model_provider"] == edits[1]["value"],
            "administrator fixed the provider"
        );
        ensure!(
            !present(&policy["model_providers"]),
            "provider definitions are managed"
        );
        if !edits[0]["value"].is_null()
            && let Some(methods) = policy["allowed_login_methods"].as_array()
        {
            ensure!(
                methods.iter().any(|v| v == "api"),
                "administrator disabled API keys"
            );
        }
        if let Some(model) = policy["models"]["new_thread"]["model"].as_str() {
            ensure!(
                edits[2]["value"] == model,
                "administrator fixed the model for new threads"
            );
        }
        Ok(layer)
    }

    fn apply(&self, client: &mut impl Rpc) -> Result<()> {
        let response = client
            .request(
                "config/batchWrite",
                json!({
                    "edits":self.edits,"filePath":self.layer["name"]["file"],
                    "expectedVersion":self.layer["version"],"reloadUserConfig":false
                }),
            )
            .context("Codex write failed or result unknown, inspect before retrying")?;
        ensure!(
            response["status"] == "ok",
            "Codex did not confirm configuration write"
        );
        let result = client
            .request("config/read", json!({"includeLayers":true}))
            .context("Codex wrote configuration but verification failed")?;
        for change in &self.edits {
            let config = if change["value"].is_null() {
                &result["layers"]
                    .as_array()
                    .and_then(|layers| {
                        layers
                            .iter()
                            .find(|layer| layer["name"] == self.layer["name"])
                    })
                    .context("找不到写入后的用户配置层")?["config"]
            } else {
                &result["config"]
            };
            let value = get(config, change["keyPath"].as_str().unwrap());
            ensure!(
                matches(value, &change["value"]),
                "Codex wrote configuration but effective values differ"
            );
        }
        let actual = &result["config"]["model_providers"][&self.alias];
        if self.alias != "openai" && !self.edits[0]["value"].is_null() {
            ensure!(
                ![
                    "env_key",
                    "experimental_bearer_token",
                    "env_http_headers",
                    "http_headers"
                ]
                .iter()
                .any(|&key| present(&actual[key]))
                    && actual["requires_openai_auth"] != true,
                "Codex wrote configuration but other authentication settings are active"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
