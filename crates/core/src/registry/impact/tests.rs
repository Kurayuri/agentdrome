#[cfg(target_os = "linux")]
mod package;
mod projection;
mod targets;
#[cfg(unix)]
mod web;

use super::*;
use crate::registry::WebChange;
use agentdrome_contracts::{Capability, Effect, Manifest, PluginSource, Visibility};

const NODE: &str = "fixture-host";
fn read(name: &str) -> Capability {
    Capability::new(name, name, Effect::Read)
}
fn provider(id: &str, name: &str) -> Manifest {
    Manifest::new(id, id, "").capability(read(name))
}
fn consumer(id: &str, name: &str, dependency: &str) -> Manifest {
    Manifest::new(id, id, "")
        .requires(dependency)
        .capability(read(name).inject(dependency))
}
fn bind(plugin: &str, name: &str, app: &str, instance: &str) -> Binding {
    Binding {
        plugin: plugin.into(),
        capability: name.into(),
        app: app.into(),
        instance: instance.into(),
    }
}
fn registry(manifests: impl IntoIterator<Item = Manifest>) -> Registry {
    let mut r = Registry::default();
    for m in manifests {
        r.plugins
            .insert(m.id.clone(), Plugin::fixture(m, PluginSource::Installed));
    }
    r
}
fn compare(old: &Registry, new: &Registry) -> Value {
    old.impact(new, &Grants::default(), NODE, Focus::All)
        .unwrap()
}
fn row<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["capability"] == name)
        .unwrap()
}
fn affected() -> Registry {
    registry([
        provider("meter", "meter.read").app("app"),
        consumer("brief", "brief.show", "meter.read")
            .app("app")
            .capability(read("brief.help")),
        consumer("view", "render", "brief.show").app("app"),
    ])
}
