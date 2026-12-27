//! Registry diagnostics for the local operator and authorized management
//! readers. No v1 invocation or ordinary peer snapshot exposes this view.
mod edges;
#[cfg(all(test, unix))]
mod tests;
use super::{Owner, Plugin, Registry, Target, eligible};
use crate::lifecycle::{Availability, Lifecycle, ServiceKey};
use crate::{Core, Grants, internal_error, registry::bad};
use agentdrome_contracts::{Capability, ExecutionKind, Invoke, Outcome, valid_id};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    capability: String,
    app: String,
    #[serde(default)]
    instance: String,
    version: u16,
}

/// One consistent read for the selected dependency chain and both graph
/// directions. CLI resolution checks manifests, with no background runtime.
#[derive(Default)]
struct Receipts(Option<BTreeMap<String, Vec<String>>>);

impl Receipts {
    fn ready(&self, plugin: &Plugin, capability: &Capability) -> bool {
        plugin.info.execution != Some(ExecutionKind::Cordis)
            || self.0.as_ref().is_none_or(|ready| {
                ready
                    .get(plugin.id())
                    .is_some_and(|names| names.contains(&capability.id))
            })
    }
}

impl Core {
    /// For the local embedding host only. No RPC exposes this handle.
    /// The caller must supply the exact plugin and service generation from
    /// the resolved target. This never grants permission to invoke a service.
    pub async fn service_resources(
        &self,
        request: &Invoke,
        expected: &str,
        generation: u64,
    ) -> Outcome<crate::ServiceResources> {
        if (!request.node.is_empty() && request.node != self.node.id)
            || request
                .expected_plugin
                .as_deref()
                .is_some_and(|id| id != expected)
            || generation == 0
        {
            return Err(bad("Invalid service activation target"));
        }
        let snapshot = self.registry.pin().await;
        let service = snapshot.resolve(request, 1)?;
        if service.provider.id() != expected {
            return Err(bad("Unexpected service owner"));
        }
        snapshot.verify_service(service.provider, &request.capability)?;
        snapshot
            .check_injected(
                &self.grants,
                Target {
                    node: &self.node.id,
                    app: &request.app,
                    instance: &request.instance,
                },
                service.provider,
                service.capability,
                &[],
                None,
            )
            .map_err(|_| bad("Required service unavailable"))?;
        let key = ServiceKey::for_request(&self.node.id, request, expected, 1);
        self.lifecycle.registration(&key, generation).await
    }

    pub async fn explain_resolution(&self, params: Value) -> Outcome<Value> {
        let query: Query =
            serde_json::from_value(params).map_err(|_| bad("Invalid resolution query"))?;
        let mut req = Invoke::new(query.capability, Value::Null).app(query.app);
        if !query.instance.is_empty() {
            req.instance = query.instance;
        }
        if query.version == 0
            || !valid_id(&req.capability)
            || !valid_id(&req.instance)
            || (!req.app.is_empty() && !valid_id(&req.app))
        {
            return Err(bad("Invalid capability, version, application or instance"));
        }
        // A caller's node, an authenticated peer and the hub destination
        // can all differ. Only this host owns the registry being examined.
        let node = self.node.id.clone();
        let snapshot = self.registry.pin().await;
        let grants = self.grants.clone();
        let lifecycle = self.lifecycle.clone();
        #[cfg(target_os = "linux")]
        let receipts = Receipts(self.scripts.acknowledged(&req));
        #[cfg(not(target_os = "linux"))]
        let receipts = Receipts::default();
        tokio::task::spawn_blocking(move || {
            snapshot.explain(&grants, &lifecycle, &node, &req, query.version, &receipts)
        })
        .await
        .map_err(internal_error)
    }
}

impl Registry {
    fn explain(
        &self,
        grants: &Grants,
        lifecycle: &Lifecycle,
        node: &str,
        req: &Invoke,
        version: u16,
        receipts: &Receipts,
    ) -> Value {
        let group = self.group(&req.capability);
        let owner = self.effective_in(&self.config, req, group).ok().flatten();
        let route = self.resolve(req, version);
        let chosen = route.as_ref().ok().map(|s| s.provider.id());
        let ambiguous = route.as_ref().is_err_and(|e| e.code == "ambiguous");
        // Verify a selected file without running it. Failure leaves the
        // binding and all other candidates in place, exactly as for invoke.
        let mut dependencies = Value::Null;
        let mut availability = Availability::Failed;
        let result = route.and_then(|s| {
            self.verify_service(s.provider, &s.capability.id)?;
            let target = Target {
                node,
                app: &req.app,
                instance: &req.instance,
            };
            dependencies = match self.walk_injected(
                grants,
                target,
                (s.provider, s.capability),
                &[],
                None,
                |plugin, cap| receipts.ready(plugin, cap),
            ) {
                Ok(()) => {
                    availability = Availability::Ready;
                    json!({"status":availability, "reason":null, "chain":[]})
                }
                Err(blocked) => {
                    let mut report = json!(blocked);
                    availability = Availability::Waiting;
                    report["status"] = json!(availability);
                    report
                }
            };
            Ok(s.provider.id())
        });
        let (via, binding) = match owner {
            Some(Owner::Binding(row)) => (Some("binding"), Some(row)),
            Some(Owner::Target(_)) => (Some("target_owner"), None),
            None if chosen.is_some() => (Some("unique"), None),
            None => (None, None),
        };
        let fixed = owner.map(Owner::id);
        // Failed discovery can remove the live provider. Explicit intent is
        // still known from the persisted configuration of a pinned owner.
        let state = chosen.or(fixed).map(|plugin| {
            let key = ServiceKey::for_request(node, req, plugin, version);
            let generation = lifecycle.observe(self, grants, &key);
            lifecycle.state(
                key,
                !self.config.disabled.contains(plugin),
                availability,
                generation,
            )
        });
        let mut candidates = BTreeMap::new();
        let mut omitted = 0;
        for p in self.plugins.values() {
            let cap = p.info.manifest.find(&req.capability);
            let pinned = Some(p.id()) == fixed || Some(p.id()) == chosen;
            if cap.is_none() && !pinned {
                continue;
            }
            if candidates.len() >= 128 && !pinned {
                omitted += 1;
                continue;
            }
            let reason = match eligible(p, req, version, group) {
                Err(reason) => reason,
                Ok(_) if chosen == Some(p.id()) && result.is_err() => "unavailable",
                Ok(_) if chosen == Some(p.id()) => "selected",
                Ok(_) if fixed.is_some_and(|id| id != p.id()) => "bound_elsewhere",
                Ok(_) if ambiguous => "eligible",
                Ok(_) => "policy_blocked",
            };
            candidates.insert(
                p.id(),
                json!({
                    "plugin":p.id(), "version":cap.map(|c| c.version), "reason":reason,
                }),
            );
        }
        if let Some(id) = fixed
            && !self.plugins.contains_key(id)
        {
            candidates.insert(
                id,
                json!({"plugin":id,"version":null,"reason":"missing_plugin"}),
            );
        }
        let (edges, omitted_edges) = edges::report(self, grants, node, req, version, receipts);
        json!({
            "node":node, "generation":self.generation, "app":req.app,
            "instance":req.instance, "capability":req.capability, "version":version,
            "binding":binding, "via":via, "owner":fixed,
            "dependencies":dependencies, "state":state,
            "selected":result.as_ref().ok(), "error":result.as_ref().err(),
            "candidates":candidates.into_values().collect::<Vec<_>>(), "omitted":omitted,
            "edges":edges, "omitted_edges":omitted_edges
        })
    }
}
