//! A manually installed binary on an unsupported OS can explain its status.
//! No native executable discovery, profile access or host callbacks are needed.
use agentdrome_plugin_sdk::Manifest;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const MESSAGE: &str = "此原生适配器当前仅支持 Linux。";

fn manifest(id: &str, app: &str, name: &str) -> Manifest {
    Manifest::new(id, name, MESSAGE)
        .app(app)
        .instance("default")
        .instance("desktop")
        .capability(super::runtime_status().description(MESSAGE))
}

fn status(app: &str, instance: &str, default_target: &str) -> Result<Value> {
    let target = match instance {
        "default" => default_target,
        "desktop" => "desktop",
        _ => anyhow::bail!("unknown native instance"),
    };
    Ok(json!({
        "app": app, "instance": instance, "target": target,
        "status": "unavailable", "reason": "unsupported_platform",
        "platform": std::env::consts::OS, "message": MESSAGE
    }))
}

pub fn serve(id: &str, app: &str, name: &str, default_target: &str) -> Result<()> {
    agentdrome_plugin_sdk::serve(manifest(id, app, name), |_, call| {
        ensure!(call.app == app, "invalid native application");
        status(app, &call.instance, default_target)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_plugin_sdk::Effect;

    #[test]
    fn only_read_only_diagnostics_are_advertised() {
        let plugin = manifest("fixture", "fixture", "Fixture");
        assert!(plugin.requires.is_empty());
        assert_eq!(plugin.capabilities.len(), 1);
        assert_eq!(plugin.find("runtime.status").unwrap().effect, Effect::Read);
        for instance in &plugin.instances {
            let value = status("fixture", instance, "daemon").unwrap();
            assert_eq!(value["status"], "unavailable");
            assert_eq!(value["reason"], "unsupported_platform");
            assert_eq!(
                value["target"],
                if instance == "desktop" {
                    "desktop"
                } else {
                    "daemon"
                }
            );
        }
        assert!(status("fixture", "unknown", "daemon").is_err());
    }
}
