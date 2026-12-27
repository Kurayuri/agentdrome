use super::Executor;
use crate::registry::Plugin;
use agentdrome_contracts::{Call, Capability, Effect, Invoke, Visibility, valid_id};
use serde_json::{Value, json};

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
    pub(super) fn resolved(&self, plugin: &Plugin, call: &Call, capability: &Capability) -> Value {
        // The same registry snapshot routes the eventual callbacks. Publish
        // only declared and authorized resolutions, never input or secrets.
        let mut resolved = json!({});
        for name in &plugin.info.manifest.requires {
            if self.registry.host_only(name) {
                continue;
            }
            let mut req = Invoke::new(name, Value::Null).app(&call.app);
            req.instance.clone_from(&call.instance);
            if let Ok(service) = self.registry.resolve(&req, 1)
                && service.authorized(plugin, self.grants)
            {
                let provider = service.provider;
                let dep = service.capability;
                resolved[name] = json!({"id":provider.id(),"version":provider.info.manifest.version,
                        "cursor_version":dep.output_schema["x-cursor-version"].as_u64()});
                // Only direct edges of this capability receive the host's
                // preflight acknowledgement, never every entry in requires.
                if capability.inject.contains(name) {
                    resolved[name]["injected"] = json!(true);
                }
                // Trusted controllers need the effective dependency
                // surface before they may disclose any private input.
                if dep.visibility == Visibility::Private
                    && (dep.effect == Effect::Write || plugin.is_distribution())
                {
                    resolved[name]["permissions"] = json!(provider.info.manifest.permissions);
                    resolved[name]["grants"] = json!(provider.info.grants);
                    if plugin.is_distribution() {
                        resolved[name]["requires"] = json!(provider.info.manifest.requires);
                        resolved[name]["effect"] = json!(dep.effect);
                        if dep.effect == Effect::Read {
                            resolved[name]["input_fields"] = json!(input_fields(&dep.input_schema));
                        }
                    }
                }
                if let Some(hash) = self.registry.installed_digest(provider.id()) {
                    resolved[name]["digest"] = json!(hash);
                }
                if service.bound() {
                    resolved[name]["bound"] = json!(true);
                }
                let width = self.grants.parallelism(plugin.id(), name);
                if width > 0 && dep.effect == Effect::Refresh {
                    resolved[name]["parallel"] = json!(width);
                }
            }
        }
        resolved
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
