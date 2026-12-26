use crate::{
    process::Process,
    registry::{Plugin, Registry, bad},
    storage::Store,
};
use agentdrome_contracts::*;
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, time::Duration};
use tokio::{sync::mpsc::Sender, time::timeout};

pub type Stream = Sender<Value>;

use crate::Grants;
mod batch;

pub struct Executor<'a> {
    pub store: &'a Store,
    pub registry: &'a Registry,
    pub grants: &'a Grants,
}

fn validate(schema: &Value, data: &Value) -> bool {
    schema.as_object().is_some_and(|s| s.is_empty())
        || jsonschema::validator_for(schema).is_ok_and(|v| v.is_valid(data))
}
impl Executor<'_> {
    pub async fn call(
        &self,
        plugin: &Plugin,
        call: &Call,
        stream: Option<Stream>,
    ) -> Outcome<Value> {
        let seconds = if stream.is_some() { 600 } else { 90 };
        timeout(
            Duration::from_secs(seconds),
            self.run(plugin, call, Vec::new(), stream),
        )
        .await
        .map_err(|_| Fault::new("plugin_timeout", "Plugin deadline exceeded"))?
    }
    fn run<'a>(
        &'a self,
        plugin: &'a Plugin,
        call: &'a Call,
        mut stack: Vec<String>,
        stream: Option<Stream>,
    ) -> Pin<Box<dyn Future<Output = Outcome<Value>> + Send + 'a>> {
        Box::pin(async move {
            if stack.len() >= 8 || stack.contains(&call.capability) {
                return Err(bad("Cyclic plugin dependency or depth limit exceeded"));
            }
            stack.push(call.capability.clone());
            let cap = plugin.capability(&call.capability)?;
            if !validate(&cap.input_schema, &call.input) {
                return Err(bad("Input does not match the capability schema"));
            }
            self.registry.verify_executable(plugin)?;
            let mut process = Process::spawn(
                &plugin.exe,
                self.store.home(),
                plugin.id(),
                &self.grants.environment(plugin.id()),
            )?;
            // The same registry snapshot routes the eventual callbacks. Publish
            // only declared and authorized resolutions, never input or secrets.
            let mut resolved = json!({});
            for name in &plugin.info.manifest.requires {
                if self.registry.host_only(name) {
                    continue;
                }
                let mut req = Invoke::new(name, Value::Null).app(&call.app);
                req.instance.clone_from(&call.instance);
                if let Ok(provider) = self.registry.select(&req)
                    && let Ok(dep) = provider.capability(name)
                    && ((dep.visibility == Visibility::Public && dep.effect == Effect::Read)
                        || plugin.info.grants.contains(name))
                {
                    resolved[name] = json!({"id":provider.id(),"version":provider.info.manifest.version,
                        "cursor_version":dep.output_schema["x-cursor-version"].as_u64()});
                    // Let an authorized controller reject an unusable private
                    // writer during preview, before any stream is submitted.
                    if dep.effect == Effect::Write && dep.visibility == Visibility::Private {
                        resolved[name]["permissions"] = json!(provider.info.manifest.permissions);
                        resolved[name]["grants"] = json!(provider.info.grants);
                    }
                    if let Some(hash) = self.registry.installed_digest(provider.id()) {
                        resolved[name]["digest"] = json!(hash);
                    }
                    if self.registry.has_binding(&req) {
                        resolved[name]["bound"] = json!(true);
                    }
                    let width = self.grants.parallelism(plugin.id(), name);
                    if width > 0 && dep.effect == Effect::Refresh {
                        resolved[name]["parallel"] = json!(width);
                    }
                }
            }
            process.invoke(call, resolved).await?;
            let mut calls = 0;
            loop {
                let frame = process.recv().await?;
                match frame["method"].as_str() {
                    Some("host.emit") => {
                        let tx = stream
                            .as_ref()
                            .ok_or_else(|| bad("No streaming consumer"))?;
                        tx.send(frame["params"].clone())
                            .await
                            .map_err(|_| Fault::new("cancelled", "Stream closed"))?;
                    }
                    Some(method @ ("host.call" | "host.call_many")) => {
                        let batch = method == "host.call_many";
                        calls += if batch {
                            frame["params"]["inputs"]
                                .as_array()
                                .map_or(1, |values| values.len().max(1))
                        } else {
                            1
                        };
                        if calls > 256 {
                            return Err(bad("Too many plugin subcalls"));
                        }
                        let result = if batch {
                            self.batch(plugin, call, &frame["params"], &stack).await
                        } else {
                            self.dependency(plugin, call, &frame["params"], stack.clone())
                                .await
                        };
                        let id = &frame["id"];
                        let reply = match result {
                            Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
                            Err(e) => {
                                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":e.message}})
                            }
                        };
                        process.send(reply).await?;
                    }
                    Some(_) => return Err(bad("Unsupported host callback")),
                    None => {
                        let value = process.finish(frame).await?;
                        if call.phase != Phase::Preview && !validate(&cap.output_schema, &value) {
                            return Err(Fault::new(
                                "plugin_protocol",
                                "Plugin result does not match the capability schema",
                            ));
                        }
                        return Ok(value);
                    }
                }
            }
        })
    }
    async fn dependency(
        &self,
        caller: &Plugin,
        parent: &Call,
        params: &Value,
        stack: Vec<String>,
    ) -> Outcome<Value> {
        let name = params["capability"]
            .as_str()
            .ok_or_else(|| bad("Missing dependency name"))?;
        if self.registry.host_only(name) || !caller.info.manifest.requires.iter().any(|s| s == name)
        {
            return Err(bad("Undeclared plugin dependency"));
        }
        let mut req = Invoke::new(name, params["input"].clone()).app(&parent.app);
        req.instance = parent.instance.clone();
        let target = self.registry.select(&req)?;
        let cap = target.capability(name)?;
        if (cap.effect != Effect::Read && parent.phase != Phase::Apply)
            || ((cap.visibility != Visibility::Public || cap.effect != Effect::Read)
                && !caller.info.grants.iter().any(|v| v == name))
        {
            return Err(Fault::new(
                "forbidden",
                "Dependency does not permit this call",
            ));
        }
        let child = Call {
            node: parent.node.clone(),
            local_node: parent.local_node.clone(),
            hub_id: parent.hub_id.clone(),
            app: req.app,
            instance: req.instance,
            input: req.input,
            role: parent.role,
            phase: if cap.effect == Effect::Read {
                Phase::Query
            } else {
                Phase::Apply
            },
            preview: None,
            capability: req.capability,
        };
        let run = self.run(target, &child, stack, None);
        if let Some((_, _, seconds)) = self
            .grants
            .deadlines
            .iter()
            .find(|(p, c, _)| *p == caller.id() && *c == name)
        {
            timeout(Duration::from_secs(*seconds), run)
                .await
                .map_err(|_| Fault::new("plugin_timeout", "Dependency deadline exceeded"))?
        } else {
            run.await
        }
    }
}
