//! Decode the selected management action into one explicitly scoped binding.
use super::{Action, Scope, WebChange, decode, default_instance, denied};
use agentdrome_contracts::{Binding, BindingScope, Outcome, valid_id};
use serde_json::Value;

pub(super) fn change(action: &Action, selected: &Scope, input: Value) -> Outcome<WebChange> {
    #[cfg(target_os = "linux")]
    if action.id == "plugins.bind_default" {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Choice {
            capability: String,
            plugin: String,
        }
        let Choice { capability, plugin } = decode(input)?;
        if !valid_id(&capability) || !valid_id(&plugin) {
            return Err(denied());
        }
        // The caller supplies neither a wildcard nor a target. The registry
        // validates this package and capability at preview and publication.
        return Ok(WebChange::Binding {
            target: Binding {
                capability,
                plugin,
                app: String::new(),
                instance: default_instance(),
            },
            scope: BindingScope::Global,
            remove: false,
        });
    }
    let mut target: Binding = decode(input)?;
    let scope = if action.app_scoped {
        BindingScope::Application
    } else if action.scoped {
        BindingScope::Target
    } else {
        BindingScope::Global
    };
    if scope != BindingScope::Global && target.instance.is_empty() {
        target.instance = default_instance();
    }
    let matches = if action.id == "plugins.global_unbind" {
        // Only a global delegate may remove a historical wildcard.
        target.app.is_empty() || target.instance.is_empty()
    } else {
        target.app == selected.app && target.instance == selected.instance
    };
    if !matches || !valid_id(&target.capability) || !valid_id(&target.plugin) {
        return Err(denied());
    }
    Ok(WebChange::Binding {
        target,
        scope,
        remove: matches!(
            action.id,
            "plugins.unbind" | "plugins.unbind_application" | "plugins.global_unbind"
        ),
    })
}
