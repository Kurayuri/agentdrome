use crate::{
    backend::{Event, Launch},
    registry::{Plugin, Registry, bad},
    storage::Store,
};
use agentdrome_contracts::*;
use serde_json::Value;
use std::{future::Future, pin::Pin, time::Duration};
use tokio::{sync::mpsc::Sender, time::timeout};

pub type Stream = Sender<Value>;

use crate::Grants;
mod batch;
mod callbacks;
mod resolved;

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
            self.registry
                .check_injected(self.grants, call.into(), plugin, cap, &stack)
                .map_err(|_| Fault::new("unavailable", "Required plugin service unavailable"))?;
            let resolved = self.resolved(plugin, call, cap);
            let environment = self.grants.environment(plugin.id());
            let verified = self.registry.verified(plugin)?;
            let mut session = verified
                .backend()
                .invoke(Launch {
                    home: self.store.home(),
                    plugin: plugin.id(),
                    extra_env: &environment,
                    call,
                    resolved,
                })
                .await?;
            // No await between dispatch and recording the possible mutation.
            if let Some(sent) = dispatched {
                *sent = true;
            }
            let dedicated = self
                .grants
                .stream_callbacks
                .get(plugin.id())
                .copied()
                .filter(|_| plugin.is_distribution() && stream.is_some());
            let mut calls = callbacks::Budget::new(dedicated);
            let value = loop {
                session = match session.next().await? {
                    Event::Complete(value) => break value,
                    Event::Emit(next, payload) => {
                        let tx = stream
                            .as_ref()
                            .ok_or_else(|| bad("No streaming consumer"))?;
                        tx.send(payload)
                            .await
                            .map_err(|_| Fault::new("cancelled", "Stream closed"))?;
                        next
                    }
                    Event::Request {
                        mut next,
                        id,
                        params,
                        batch,
                    } => {
                        calls.charge(&params, batch)?;
                        let result = if batch {
                            self.batch(plugin, call, &params, &stack).await
                        } else {
                            self.dependency(plugin, call, &params, stack.clone()).await
                        };
                        next.respond(id, result).await?;
                        next
                    }
                };
            };
            if call.phase != Phase::Preview && !validate(&cap.output_schema, &value) {
                return Err(Fault::new(
                    "plugin_protocol",
                    "Plugin result does not match the capability schema",
                ));
            }
            Ok(value)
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
        let service = self.registry.resolve(&req, 1)?;
        let target = service.provider;
        let cap = service.capability;
        if !service.authorized(caller, self.grants)
            || (cap.effect != Effect::Read && parent.phase != Phase::Apply)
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
