use super::*;
use agentdrome_contracts::{Effect, Manifest, PluginSource};
use serde_json::Value;

fn add(registry: &mut Registry, id: &str, version: u16) {
    let mut cap = Capability::new("a", "A", Effect::Read);
    cap.version = version;
    let manifest = Manifest::new(id, id, "").capability(cap);
    registry.plugins.insert(
        id.into(),
        Plugin::fixture(manifest, PluginSource::Installed),
    );
}

fn binding(capability: &str, plugin: &str) -> Binding {
    Binding {
        capability: capability.into(),
        plugin: plugin.into(),
        app: "".into(),
        instance: "".into(),
    }
}

#[test]
fn contract_is_checked_after_pinning_and_never_chooses_by_package_version() {
    let mut r = Registry::default();
    // A future contract can be exercised in the resolver without relaxing
    // v1 registration or introducing a new interpretation of Invoke.
    add(&mut r, "first", 1);
    add(&mut r, "next", 2);
    let req = Invoke::new("a", Value::Null);
    assert_eq!(r.select(&req).unwrap().id(), "first");
    assert_eq!(r.resolve(&req, 2).unwrap().provider.id(), "next");
    r.config.bindings.push(binding("a", "first"));
    assert_eq!(r.resolve(&req, 2).err().unwrap().code, "unavailable");
    r.config.bindings[0].plugin = "missing".into();
    assert_eq!(r.resolve(&req, 1).err().unwrap().code, "not_found");
}

#[test]
fn sibling_binding_pins_incomplete_group_and_target_owner_requires_app() {
    let mut r = Registry::default();
    add(&mut r, "partial", 1);
    add(&mut r, "complete", 1);
    r.plugins
        .get_mut("complete")
        .unwrap()
        .info
        .manifest
        .capabilities
        .push(Capability::new("b", "B", Effect::Read));
    r.groups.push(Group {
        scope: Scope::Target,
        members: &["a", "b"],
    });
    r.target_owners.insert(("a", "one"), "complete");
    let req = Invoke::new("a", Value::Null);
    assert_eq!(r.select(&req).err().unwrap().code, "invalid_request");
    let req = req.app("one");
    let resolved = r.resolve(&req, 1).unwrap();
    assert_eq!(resolved.provider.id(), "complete");
    assert!(resolved.bound());
    r.config.bindings.push(binding("b", "partial"));
    assert_eq!(r.select(&req).err().unwrap().code, "unavailable");
    r.config.bindings.push(binding("a", "complete"));
    assert_eq!(r.select(&req).err().unwrap().code, "unavailable");
    r.config.bindings[1].app = "one".into();
    assert_eq!(r.select(&req).unwrap().id(), "complete");
}

#[test]
fn direct_and_distribution_only_policies_remain_stronger_than_binding() {
    let mut r = Registry::default();
    add(&mut r, "candidate", 1);
    let req = Invoke::new("a", Value::Null);
    r.config.bindings.push(binding("a", "candidate"));
    r.direct.insert("a");
    assert_eq!(r.select(&req).err().unwrap().code, "forbidden");
    r.stateful.insert("a");
    r.builtin_only.insert("a", "candidate");
    assert_eq!(r.select(&req).err().unwrap().code, "unavailable");
}

#[test]
fn equivalent_bindings_explain_the_requested_member_when_present() {
    let mut r = Registry::default();
    r.groups.push(Group {
        scope: Scope::Target,
        members: &["a", "b"],
    });
    let req = Invoke::new("a", Value::Null);
    r.config.bindings.push(binding("b", "implementation"));
    for expected in ["b", "a"] {
        let Some(Owner::Binding(row)) = r.effective_in(&r.config, &req, r.group("a")).unwrap()
        else {
            panic!("Expected a binding");
        };
        assert_eq!(row.capability, expected);
        r.config.bindings.push(binding("a", "implementation"));
    }
}
