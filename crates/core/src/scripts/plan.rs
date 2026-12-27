//! The registry decides what the bridge can see. A change of provider under
//! the same name is still a withdrawal, including indirect replacements.
use super::*;
use crate::{
    CordisActivation, CordisScope, Grants,
    lifecycle::{Lifecycle, ServiceKey},
    registry::{Plugin, Registry},
};
use agentdrome_contracts::{Effect, Invoke, Manifest};
use serde_json::Value;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Target {
    pub app: String,
    pub instance: String,
}

impl Target {
    pub fn request(&self, capability: &str) -> Invoke {
        let mut request = Invoke::new(capability, Value::Null).app(&self.app);
        request.instance.clone_from(&self.instance);
        request
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Provider {
    pub key: ServiceKey,
    pub generation: u64,
}

pub(super) type Services = BTreeMap<String, Provider>;

pub(crate) struct Plan {
    pub(super) target: Target,
    pub(super) plugin: CordisPlugin,
    pub(super) manifest: Manifest,
    pub(super) providers: Services,
    pub(super) epoch: u64,
}

pub(crate) struct Resolver<'a> {
    pub registry: &'a Registry,
    pub grants: &'a Grants,
    pub lifecycle: &'a Lifecycle,
    pub node: &'a str,
}

impl Resolver<'_> {
    pub fn plan(
        &self,
        plugin: &Plugin,
        script: &CordisPlugin,
        app: &str,
        instance: &str,
    ) -> Outcome<Plan> {
        let manifest = &plugin.info.manifest;
        let target = Target {
            app: app.to_owned(),
            instance: instance.to_owned(),
        };
        if manifest.id != script.id
            || !manifest.capabilities.iter().any(|cap| {
                self.registry
                    .resolve(&target.request(&cap.id), cap.version)
                    .is_ok_and(|service| service.provider.id() == script.id)
            })
            || manifest
                .capabilities
                .iter()
                .any(|cap| cap.effect != Effect::Read)
        {
            return Err(Fault::new(
                "forbidden",
                "A Cordis scope requires a selected query service",
            ));
        }
        let providers = manifest
            .requires
            .iter()
            .filter_map(|name| {
                self.provider(plugin, &target, name)
                    .map(|provider| (name.clone(), provider))
            })
            .collect();
        Ok(Plan {
            target,
            plugin: script.clone(),
            manifest: manifest.clone(),
            providers,
            epoch: self.registry.generation,
        })
    }

    fn provider(&self, caller: &Plugin, target: &Target, name: &String) -> Option<Provider> {
        if self.registry.host_only(name) || name.starts_with("plugin.") {
            return None;
        }
        let request = target.request(name);
        let service = self.registry.resolve(&request, 1).ok()?;
        if !service.authorized(caller, self.grants) || service.capability.effect != Effect::Read {
            return None;
        }
        let provider = service.provider;
        self.registry.verify_service(provider, name).ok()?;
        // A mandatory cycle cannot yield a proxy. Optional edges are checked
        // here for eligibility, and again with the live path on every call.
        self.registry
            .check_injected(
                self.grants,
                crate::registry::Target {
                    node: self.node,
                    app: &target.app,
                    instance: &target.instance,
                },
                provider,
                service.capability,
                std::slice::from_ref(name),
                None,
            )
            .ok()?;
        let key = ServiceKey::for_request(
            self.node,
            &request,
            provider.id(),
            service.capability.version,
        );
        let generation = self.lifecycle.observe(self.registry, self.grants, &key);
        Some(Provider { key, generation })
    }
}

impl Plan {
    pub fn scope(&self, generation: u64) -> CordisScope {
        CordisScope {
            app: self.target.app.clone(),
            instance: self.target.instance.clone(),
            generation,
            capabilities: self
                .manifest
                .capabilities
                .iter()
                .map(|cap| cap.id.clone())
                .collect(),
        }
    }

    pub fn activation(&self) -> CordisActivation {
        CordisActivation {
            inject: self
                .manifest
                .capabilities
                .iter()
                .map(|cap| (cap.id.clone(), cap.inject.clone()))
                .collect(),
            services: self.providers.keys().cloned().collect(),
            revision: 1,
        }
    }
}
