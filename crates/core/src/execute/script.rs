//! A callback receives only the caller's pinned, host-issued context.
use super::{Context, Executor, callbacks};
use crate::{
    CordisPlugin,
    cordis::CordisCall,
    registry::{Plugin, Verified, bad},
    scripts::{Resolver, Session},
};
use agentdrome_contracts::{Capability, Fault, Outcome, Phase};
use serde_json::Value;

// A CLI dependency lives through its consumer and is reused by callbacks.
// The resident host owns its own handles. Neither path reacquires a newer
// generation mid-call if an acknowledged provider disappears.
#[derive(Default)]
pub(super) struct Required(Vec<(String, Session)>);

impl Required {
    fn get(&self, id: &str) -> Option<&Session> {
        self.0
            .iter()
            .find_map(|(name, session)| (name == id).then_some(session))
    }

    pub(super) async fn close(&self) -> Outcome<()> {
        let mut result = Ok(());
        for (_, session) in self.0.iter().rev() {
            if session.temporary {
                result = result.and(session.service.unmount().await);
            }
        }
        result
    }
}

impl Context<'_> {
    fn mounted(&self, plugin: &str) -> Option<&Session> {
        self.required.get().and_then(|r| r.get(plugin)).or_else(|| {
            let parent = self.ancestor?;
            (self.call.app == parent.call.app && self.call.instance == parent.call.instance)
                .then(|| parent.mounted(plugin))
                .flatten()
        })
    }
}

impl Executor<'_> {
    async fn acquire(
        &self,
        context: &Context<'_>,
        plugin: &Plugin,
        script: &CordisPlugin,
    ) -> Outcome<Session> {
        let host = self
            .scripts
            .ok_or_else(|| Fault::new("forbidden", "No live script scopes in a binding draft"))?;
        let call = context.call;
        let plan = Resolver {
            registry: self.registry,
            resident: Some(host),
            grants: self.grants,
            lifecycle: self.lifecycle,
            node: &call.local_node,
        }
        .plan(plugin, script, &call.app, &call.instance)?;
        context.check(self.registry)?;
        host.acquire(self.store.home(), plan).await
    }

    pub(super) async fn prepare_required(
        &self,
        context: &Context<'_>,
        dependencies: Vec<(&Plugin, &Capability)>,
    ) -> Outcome<()> {
        let mut mounted = Required::default();
        let unavailable = || Fault::new("unavailable", "Required plugin service unavailable");
        let result = async {
            for (plugin, capability) in &dependencies {
                let id = plugin.id();
                let session = match context.mounted(id).or_else(|| mounted.get(id)) {
                    Some(session) => session,
                    None => {
                        let Verified::Cordis(script) = self.registry.verified(plugin)? else {
                            return Err(unavailable());
                        };
                        let session = self.acquire(context, plugin, &script).await?;
                        mounted.0.push((id.to_owned(), session));
                        &mounted.0.last().unwrap().1
                    }
                };
                if !session.service.ready()?.contains(&capability.id) {
                    return Err(unavailable());
                }
                context.check(self.registry)?;
            }
            Ok(())
        }
        .await;
        context.required.set(mounted).map_err(|_| unavailable())?;
        result.map_err(|_| unavailable())
    }

    pub(super) async fn script(
        &self,
        context: &Context<'_>,
        script: &CordisPlugin,
    ) -> Outcome<Value> {
        let call = context.call;
        if call.phase != Phase::Query || call.preview.is_some() {
            return Err(bad("Only queries may use this Cordis bridge"));
        }
        let owned;
        let pinned = context.mounted(context.plugin.id());
        let session = if let Some(parent) = pinned {
            parent
        } else {
            owned = self.acquire(context, context.plugin, script).await?;
            &owned
        };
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
        if session.temporary && pinned.is_none() {
            session.service.unmount().await?;
        }
        context.check(self.registry)?;
        result
    }
}
