//! The public standalone API has no callback authority. The scoped API
//! accepts a host-issued context and forwards only the admitted inputs.
use super::{CordisService, check_capability, deadline, protocol, stale};
use crate::cordis::CordisCall;
use agentdrome_contracts::{Call, Fault, Outcome, Phase, valid_id};
use serde_json::Value;
use std::{collections::HashSet, future::Future, time::Duration};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

const INVOKE: Duration = Duration::from_secs(90);

impl CordisService {
    pub async fn invoke(&self, capability: &str, input: Value) -> Outcome<Value> {
        let scope = &self.activation.scope;
        let call = Call {
            local_node: String::new(),
            node: String::new(),
            hub_id: None,
            app: scope.app.clone(),
            instance: scope.instance.clone(),
            capability: capability.to_owned(),
            input,
            phase: Phase::Query,
            role: Default::default(),
            preview: None,
        };
        self.invoke_scoped(
            CordisCall {
                plugin: &self.activation.plugin,
                call: &call,
                generation: scope.generation,
                id: Uuid::new_v4(),
                deadline: Instant::now() + INVOKE,
                services: &[],
                lease: None,
            },
            |_| async { Err(protocol()) },
        )
        .await
    }

    pub(crate) async fn invoke_scoped<F, Fut>(
        &self,
        mut context: CordisCall<'_>,
        callback: F,
    ) -> Outcome<Value>
    where
        F: FnMut(Value) -> Fut + Send,
        Fut: Future<Output = Outcome<Value>> + Send,
    {
        let scope = &self.activation.scope;
        let call = context.call;
        check_capability(scope, &call.capability)?;
        if context.plugin != &self.activation.plugin
            || context.generation != scope.generation
            || call.app != scope.app
            || call.instance != scope.instance
        {
            return Err(stale());
        }
        let mut services = HashSet::new();
        if call.phase != Phase::Query
            || call.preview.is_some()
            || context.id.get_version_num() != 4
            || context.id.get_variant() != uuid::Variant::RFC4122
            || context.services.len() > 256
            || !context
                .services
                .iter()
                .all(|name| valid_id(name) && !name.starts_with("plugin.") && services.insert(name))
        {
            return Err(Fault::new("forbidden", "Invalid Cordis query context"));
        }
        context.deadline = context.deadline.min(Instant::now() + INVOKE);
        timeout_at(context.deadline, self.run(context, callback))
            .await
            .map_err(|_| deadline())?
    }

    async fn run<F, Fut>(&self, context: CordisCall<'_>, callback: F) -> Outcome<Value>
    where
        F: FnMut(Value) -> Fut + Send,
        Fut: Future<Output = Outcome<Value>> + Send,
    {
        let scope = &self.activation.scope;
        // A handle pins the original bridge. Never look up a replacement
        // worker by name, even if it advertises the same app and generation.
        let _active = self.activation.gate.try_read().map_err(|_| stale())?;
        self.live()?;
        let access = self
            .activation
            .bindings
            .as_ref()
            .map(|bindings| bindings.admit(&context.call.capability, context.services))
            .transpose()?;
        self.activation
            .bridge
            .invoke(context, scope.address(), access, callback)
            .await
    }

    pub async fn unmount(&self) -> Outcome<()> {
        self.slot.unmount(&self.activation).await
    }
}
