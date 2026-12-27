use crate::{
    backend::{Event, Launch},
    lifecycle::{Lifecycle, ServiceKey},
    registry::{Plugin, Registry, bad},
    storage::Store,
};
use agentdrome_contracts::*;
use serde_json::Value;
use std::{future::Future, pin::Pin, time::Duration};
use tokio::{sync::mpsc::Sender, time::timeout_at};

pub type Stream = Sender<Value>;

use crate::Grants;
mod audit;
mod batch;
mod callbacks;
mod context;
pub use context::StreamGuard;
use context::{Context, deadline};
mod resolved;
#[cfg(target_os = "linux")]
mod script;
#[cfg(all(test, unix))]
mod stream_tests;

pub struct Executor<'a> {
    pub store: &'a Store,
    pub registry: &'a Registry,
    pub grants: &'a Grants,
    pub lifecycle: &'a Lifecycle,
    #[cfg(target_os = "linux")]
    pub scripts: Option<&'a crate::scripts::Host>,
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
        let context = Context::root(self.registry, plugin, call, stream.is_some());
        #[cfg(target_os = "linux")]
        let mut trace = audit::Trace::new(self.store, call);
        #[cfg(target_os = "linux")]
        let context = Context {
            audit: (stream.is_none() && self.scripts.is_some()).then_some(&trace),
            ..context
        };
        let result = self.run(context, stream, dispatched).await;
        #[cfg(target_os = "linux")]
        trace.commit(&result)?;
        result
    }

    pub(crate) async fn stream(
        &self,
        plugin: &Plugin,
        call: &Call,
        stream: Stream,
        admit: impl FnOnce(StreamGuard) -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        let context = Context::root(self.registry, plugin, call, true);
        admit(StreamGuard(context.lease.clone()))?;
        self.run(context, Some(stream), None).await
    }

    fn run<'a>(
        &'a self,
        context: Context<'a>,
        stream: Option<Stream>,
        dispatched: Option<&'a mut bool>,
    ) -> Pin<Box<dyn Future<Output = Outcome<Value>> + Send + 'a>> {
        Box::pin(async move {
            #[cfg(target_os = "linux")]
            audit::begin(&context);
            let result = self
                .lifecycle
                .metrics
                .measure(
                    context.plugin,
                    context.lease.clone(),
                    self.checked(&context, stream, dispatched),
                )
                .await;
            #[cfg(target_os = "linux")]
            audit::finish(&context, &result);
            result
        })
    }

    async fn checked(
        &self,
        context: &Context<'_>,
        stream: Option<Stream>,
        dispatched: Option<&mut bool>,
    ) -> Outcome<Value> {
        context.check(self.registry)?;
        // Dropping this future cancels the outstanding backend operation
        // together with its descendants. No scope can extend its parent.
        let execute = async {
            let result = self.execute(context, stream, dispatched).await;
            #[cfg(target_os = "linux")]
            if let Some(required) = context.required.get() {
                required.close().await?;
            }
            result
        };
        let result = tokio::select! {
            biased;
            _ = context.lease.revoked() => Err(Fault::new("forbidden", "Plugin authorization was revoked")),
            result = timeout_at(context.deadline, execute) => result.map_err(|_| deadline())?,
        };
        context.check(self.registry)?;
        result.map_err(|error| {
            // Plugin text may echo arbitrary input. Only the local
            // distribution may explain a top-level refusal verbatim.
            if error.code == "plugin_error" && context.parent.is_some() {
                let message = (context.trusted_caller
                    && context.plugin.is_distribution()
                    && context.call.node == context.call.local_node)
                    .then(|| {
                        self.grants.reviewed_message(
                            context.plugin.id(),
                            &context.call.capability,
                            &error.message,
                        )
                    })
                    .flatten()
                    .unwrap_or("Dependency failed");
                Fault::new("plugin_error", message)
            } else if error.code == "plugin_error" && !context.plugin.is_distribution() {
                Fault::new("plugin_error", "Plugin refused request")
            } else {
                error
            }
        })
    }

    async fn execute(
        &self,
        context: &Context<'_>,
        stream: Option<Stream>,
        dispatched: Option<&mut bool>,
    ) -> Outcome<Value> {
        let plugin = context.plugin;
        let call = context.call;
        let cap = plugin.capability(&call.capability)?;
        if (cap.effect == Effect::Read) != (call.phase == Phase::Query) {
            return Err(bad("Invalid phase for the selected service"));
        }
        if !validate(&cap.input_schema, &call.input) {
            return Err(bad("Input does not match the capability schema"));
        }
        let key = ServiceKey::for_call(call, plugin.id(), cap.version);
        let generation = self.lifecycle.observe(self.registry, self.grants, &key);
        let _required = self
            .registry
            .check_injected(
                self.grants,
                call.into(),
                plugin,
                cap,
                &context.path,
                Some(&context.lease),
            )
            .map_err(|_blocked| {
                #[cfg(target_os = "linux")]
                audit::blocked(
                    context,
                    if _blocked.reason == "cycle" {
                        audit::Block::Cycle
                    } else {
                        audit::Block::Unavailable
                    },
                );
                Fault::new("unavailable", "Required plugin service unavailable")
            })?;
        let verified = self.registry.verified(plugin)?;
        verified.check(&cap.id)?;
        context.check(self.registry)?;
        #[cfg(target_os = "linux")]
        if !_required.is_empty() {
            self.prepare_required(context, _required)
                .await
                .inspect_err(|_| {
                    audit::blocked(context, audit::Block::Unavailable);
                })?;
            context.check(self.registry)?;
        }
        let activity = self.lifecycle.enter(
            key,
            generation,
            self.registry,
            self.grants,
            &context.path[..context.path.len() - 1],
        )?;
        // Publication may have withdrawn a grant while admission waited.
        context.check(self.registry)?;
        let value = match &verified {
            #[cfg(target_os = "linux")]
            crate::registry::Verified::Cordis(script) => {
                if stream.is_some() {
                    return Err(bad("Cordis does not accept streaming calls"));
                }
                self.script(context, script).await?
            }
            _ => {
                self.native(context, verified.backend()?, stream, dispatched)
                    .await?
            }
        };
        if call.phase != Phase::Preview && !validate(&cap.output_schema, &value) {
            return Err(Fault::new(
                "plugin_protocol",
                "Plugin result does not match the capability schema",
            ));
        }
        if call.phase == Phase::Apply {
            context.check(self.registry)?;
            activity.committed(
                self.grants,
                context.generation,
                &context.lease,
                call,
                &value,
            )?;
        }
        Ok(value)
    }

    async fn native(
        &self,
        context: &Context<'_>,
        backend: crate::backend::Backend<'_>,
        stream: Option<Stream>,
        dispatched: Option<&mut bool>,
    ) -> Outcome<Value> {
        let plugin = context.plugin;
        let call = context.call;
        let resolved = self.resolved(plugin, call, plugin.capability(&call.capability)?);
        let environment = self.grants.environment(plugin.id());
        let mut session = backend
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
        loop {
            session = match session.next().await? {
                Event::Complete(value) => return Ok(value),
                Event::Emit(next, payload) => {
                    let tx = stream
                        .as_ref()
                        .ok_or_else(|| bad("No streaming consumer"))?;
                    let permit = tx
                        .reserve()
                        .await
                        .map_err(|_| Fault::new("cancelled", "Stream closed"))?;
                    context.check(self.registry)?;
                    context.lease.publish(|| permit.send(payload))?;
                    next
                }
                Event::Request {
                    mut next,
                    id,
                    params,
                    batch,
                } => {
                    calls.charge(&params, batch)?;
                    context.check(self.registry)?;
                    let result = if !callbacks::valid_parameters(&params, batch) {
                        Err(bad("Invalid dependency parameters"))
                    } else if batch {
                        self.batch(context, &params).await
                    } else {
                        self.dependency(context, &params, None).await
                    };
                    context.check(self.registry)?;
                    next.respond(id, result).await?;
                    next
                }
            };
        }
    }

    async fn dependency(
        &self,
        context: &Context<'_>,
        params: &Value,
        maximum: Option<Duration>,
    ) -> Outcome<Value> {
        context.check(self.registry)?;
        let caller = context.plugin;
        let parent = context.call;
        let name = params["capability"]
            .as_str()
            .ok_or_else(|| bad("Missing dependency name"))?;
        if self.registry.host_only(name) || !caller.info.manifest.requires.iter().any(|s| s == name)
        {
            #[cfg(target_os = "linux")]
            audit::blocked(context, audit::Block::Undeclared);
            return Err(bad("Undeclared plugin dependency"));
        }
        let mut req = Invoke::new(name, params["input"].clone()).app(&parent.app);
        req.instance = parent.instance.clone();
        let service = self.registry.resolve(&req, 1).inspect_err(|_| {
            #[cfg(target_os = "linux")]
            audit::blocked(context, audit::Block::Unavailable);
        })?;
        let target = service.provider;
        let cap = service.capability;
        if !service.authorized(caller, self.grants)
            || (cap.effect != Effect::Read && parent.phase != Phase::Apply)
        {
            #[cfg(target_os = "linux")]
            audit::blocked(context, audit::Block::Forbidden);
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
        let policy = self
            .grants
            .deadlines
            .iter()
            .find(|(p, c, _)| *p == caller.id() && *c == name)
            .map(|(_, _, seconds)| Duration::from_secs(*seconds));
        let budget = policy.into_iter().chain(maximum).min();
        self.run(context.child(target, &child, budget)?, None, None)
            .await
    }
}
