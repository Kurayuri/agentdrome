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
            process.invoke(call).await?;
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
                    Some("host.call") => {
                        calls += 1;
                        if calls > 256 {
                            return Err(bad("Too many plugin subcalls"));
                        }
                        let result = self
                            .dependency(plugin, call, &frame["params"], stack.clone())
                            .await;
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
        if !caller.info.manifest.requires.iter().any(|s| s == name) {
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
        self.run(target, &child, stack, None).await
    }
}
