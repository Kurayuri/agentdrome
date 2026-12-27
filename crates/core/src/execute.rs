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
mod callbacks;

pub struct Executor<'a> {
    pub store: &'a Store,
    pub registry: &'a Registry,
    pub grants: &'a Grants,
}

fn validate(schema: &Value, data: &Value) -> bool {
    schema.as_object().is_some_and(|s| s.is_empty())
        || jsonschema::validator_for(schema).is_ok_and(|v| v.is_valid(data))
}

// An optional input can be advertised without disclosing schema examples,
// nested objects, defaults or values from an invocation.
fn input_fields(schema: &Value) -> Vec<&str> {
    schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.keys())
        .map(String::as_str)
        .filter(|name| valid_id(name))
        .collect()
}

impl Executor<'_> {
    pub async fn call(
        &self,
        plugin: &Plugin,
        call: &Call,
        stream: Option<Stream>,
    ) -> Outcome<Value> {
        self.dispatch(plugin, call, stream, None).await
    }

    /// A v1 error after dispatch does not prove that the plugin rolled back.
    /// In particular, an import can fail after committing an earlier record.
    /// Keep ordinary reads, previews and failures before dispatch unchanged.
    pub(crate) async fn managed_apply(&self, plugin: &Plugin, call: &Call) -> Outcome<Value> {
        debug_assert_eq!(call.phase, Phase::Apply);
        let mut dispatched = false;
        match self
            .dispatch(plugin, call, None, Some(&mut dispatched))
            .await
        {
            Err(_) if dispatched => Err(Fault::new(
                "outcome_unknown",
                "Check the target before retrying",
            )),
            result => result,
        }
    }

    async fn dispatch(
        &self,
        plugin: &Plugin,
        call: &Call,
        stream: Option<Stream>,
        dispatched: Option<&mut bool>,
    ) -> Outcome<Value> {
        let seconds = if stream.is_some() { 600 } else { 90 };
        timeout(
            Duration::from_secs(seconds),
            self.run(plugin, call, Vec::new(), stream, dispatched),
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
        dispatched: Option<&'a mut bool>,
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
                    && self.grants.can_automate(provider.id(), name)
                    && let Ok(dep) = provider.capability(name)
                    && ((dep.visibility == Visibility::Public && dep.effect == Effect::Read)
                        || plugin.info.grants.contains(name))
                {
                    resolved[name] = json!({"id":provider.id(),"version":provider.info.manifest.version,
                        "cursor_version":dep.output_schema["x-cursor-version"].as_u64()});
                    // Trusted controllers need the effective dependency
                    // surface before they may disclose any private input.
                    if dep.visibility == Visibility::Private
                        && (dep.effect == Effect::Write || plugin.info.builtin)
                    {
                        resolved[name]["permissions"] = json!(provider.info.manifest.permissions);
                        resolved[name]["grants"] = json!(provider.info.grants);
                        if plugin.info.builtin {
                            resolved[name]["requires"] = json!(provider.info.manifest.requires);
                            resolved[name]["effect"] = json!(dep.effect);
                            if dep.effect == Effect::Read {
                                resolved[name]["input_fields"] =
                                    json!(input_fields(&dep.input_schema));
                            }
                        }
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
            // The frame is newline-delimited. No await between completing
            // the send and recording that the handler can now mutate state.
            process.invoke(call, resolved).await?;
            if let Some(sent) = dispatched {
                *sent = true;
            }
            let dedicated = self
                .grants
                .stream_callbacks
                .get(plugin.id())
                .copied()
                .filter(|_| plugin.info.builtin && stream.is_some());
            let mut calls = callbacks::Budget::new(dedicated);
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
                        calls.charge(&frame["params"], batch)?;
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
        if !self.grants.can_automate(target.id(), name)
            || (cap.effect != Effect::Read && parent.phase != Phase::Apply)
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
        let run = self.run(target, &child, stack, None, None);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_only_valid_top_level_property_names() {
        let schema = json!({"properties":{
            "allowed_name":{"properties":{"inner":{}},"default":"example"},
            "invalid name":{},"/":{},"":{}
        },"required":["unlisted"]});
        assert_eq!(input_fields(&schema), ["allowed_name"]);
        assert!(input_fields(&json!({"properties": ["invalid"]})).is_empty());
        assert!(input_fields(&Value::Null).is_empty());
    }
}
