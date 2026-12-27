//! A callback receives only the caller's pinned, host-issued context.
use super::{Context, Executor, callbacks};
use crate::{CordisPlugin, cordis::CordisCall, registry::bad, scripts::Resolver};
use agentdrome_contracts::{Fault, Outcome, Phase};
use serde_json::Value;

impl Executor<'_> {
    pub(super) async fn script(
        &self,
        context: &Context<'_>,
        script: &CordisPlugin,
    ) -> Outcome<Value> {
        let call = context.call;
        if call.phase != Phase::Query || call.preview.is_some() {
            return Err(bad("Only queries may use this Cordis bridge"));
        }
        let host = self
            .scripts
            .ok_or_else(|| Fault::new("forbidden", "No live script scopes in a binding draft"))?;
        let plan = Resolver {
            registry: self.registry,
            grants: self.grants,
            lifecycle: self.lifecycle,
            node: &call.local_node,
        }
        .plan(context.plugin, script, &call.app, &call.instance)?;
        context.check(self.registry)?;
        let session = host.acquire(self.store.home(), plan).await?;
        context.check(self.registry)?;
        let request = CordisCall {
            plugin: script,
            call,
            generation: session.generation,
            id: context.id,
            deadline: context.deadline,
            services: &session.services,
            lease: Some(context.lease.clone()),
        };
        let mut budget = callbacks::Budget::new(None);
        let result = session
            .service
            .invoke_scoped(request, |params| {
                let charged = budget.charge(&params, false);
                async move {
                    charged?;
                    if !callbacks::valid_parameters(&params, false) {
                        return Err(bad("Invalid Cordis dependency parameters"));
                    }
                    self.dependency(context, &params, None).await
                }
            })
            .await;
        if session.temporary {
            session.service.unmount().await?;
        }
        context.check(self.registry)?;
        result
    }
}
