use super::*;
use crate::registry::{Plugin, Program, digest};
use agentdrome_contracts::{Binding, Capability, Effect, Manifest, PluginSource, Visibility};
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::TempDir;

struct Fixture {
    home: TempDir,
    registry: Registry,
}

impl Fixture {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            registry: Registry::default(),
        }
    }

    fn add(&mut self, id: &str, name: &str, required: &[&str]) -> &mut Plugin {
        let exe = self.home.path().join(id);
        let marker = self.home.path().join("unexpected-launch");
        fs::write(&exe, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let sha256 = digest(&exe).unwrap();
        let mut cap = Capability::new(name, "private title", Effect::Read);
        cap.inject = required.iter().map(|id| id.to_string()).collect();
        let mut manifest = Manifest::new(id, id, "private details");
        manifest.requires = cap.inject.clone();
        let mut plugin = Plugin::fixture(manifest.capability(cap), PluginSource::Installed);
        self.registry
            .config
            .installed
            .insert(id.to_owned(), sha256.clone());
        plugin.program = Program::ProcessV1 { exe, sha256 };
        self.registry.plugins.insert(id.to_owned(), plugin);
        self.registry.plugins.get_mut(id).unwrap()
    }

    fn bind(&mut self, name: &str, id: &str) {
        self.registry.config.bindings.push(Binding {
            capability: name.into(),
            plugin: id.into(),
            app: "app".into(),
            instance: "desk".into(),
        });
    }

    fn report(&self, name: &str, version: u16) -> Value {
        let mut req = Invoke::new(name, Value::Null).app("app");
        req.instance = "desk".into();
        let report = self.registry.explain(
            &Grants::default(),
            &Lifecycle::default(),
            "local",
            &req,
            version,
            &Receipts::default(),
        );
        let wire = report.to_string();
        assert!(!wire.contains("private title") && !wire.contains("private details"));
        assert!(!wire.contains(self.home.path().to_str().unwrap()));
        assert!(!self.home.path().join("unexpected-launch").exists());
        for edge in report["edges"].as_array().unwrap() {
            for point in [&edge["provider"], &edge["consumer"]] {
                assert_eq!(point["node"], "local");
                assert_eq!(point["app"], "app");
                assert_eq!(point["instance"], "desk");
            }
        }
        report
    }
}

fn links(report: &Value) -> Vec<Value> {
    report["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            json!([
                edge["consumer"]["capability"],
                edge["provider"]["capability"],
                edge["reason"]
            ])
        })
        .collect()
}

#[test]
fn both_directions_use_only_selected_mandatory_edges_in_the_requested_scope() {
    let mut f = Fixture::new();
    f.add("brief", "show", &["feed"])
        .info
        .manifest
        .requires
        .push("optional".into());
    f.add("other", "show", &["optional"]);
    f.bind("show", "brief");
    f.add("source", "feed", &["base"]);
    f.add("ledger", "base", &[]);
    f.add("optional", "optional", &[]);
    f.add("sibling", "extra", &["base"]);
    f.add("wrong-app", "foreign", &["feed"])
        .info
        .manifest
        .apps
        .push("other".into());
    f.add("wrong-desk", "foreign2", &["feed"])
        .info
        .manifest
        .instances
        .push("other".into());
    assert_eq!(
        links(&f.report("show", 1)),
        [json!(["show", "feed", null]), json!(["feed", "base", null]),]
    );
    assert_eq!(
        links(&f.report("feed", 1)),
        [json!(["feed", "base", null]), json!(["show", "feed", null]),]
    );
    assert_eq!(
        links(&f.report("base", 1)),
        [
            json!(["extra", "base", null]),
            json!(["feed", "base", null]),
            json!(["show", "feed", null]),
        ]
    );
    assert!(links(&f.report("optional", 1)).is_empty());
    let different = f.report("feed", 2);
    assert_eq!(different["candidates"][0]["reason"], "version_mismatch");
    assert!(links(&different).is_empty());
}

#[test]
fn failures_are_reported_per_edge_and_do_not_expose_a_restricted_subtree() {
    let mut f = Fixture::new();
    f.add("brief", "show", &["left", "right", "absent", "internal"]);
    f.add("west", "left", &["secret"])
        .info
        .grants
        .push("secret".into());
    f.add("east", "right", &["secret"]);
    f.add("source", "secret", &["base"])
        .info
        .manifest
        .capabilities[0]
        .visibility = Visibility::Private;
    f.add("ledger", "base", &[]);
    f.add("hidden", "internal", &[]);
    f.registry.direct.insert("internal");
    let report = f.report("show", 1);
    assert_eq!(
        links(&report),
        [
            json!(["show", "left", null]),
            json!(["left", "secret", null]),
            json!(["secret", "base", null]),
            json!(["show", "right", null]),
            json!(["right", "secret", "forbidden"]),
            json!(["show", "absent", "missing"]),
            json!(["show", "internal", "host_only"]),
        ]
    );
    assert!(report["edges"][5]["provider"]["plugin"].is_null());
    assert!(report["edges"][6]["provider"]["plugin"].is_null());
    assert_eq!(
        links(&f.report("right", 1)),
        [
            json!(["right", "secret", "forbidden"]),
            json!(["show", "right", null]),
        ]
    );
    assert_eq!(
        links(&f.report("absent", 1)),
        [json!(["show", "absent", "missing"])]
    );
}

#[test]
fn cycles_close_once_and_unavailable_bindings_never_fall_back() {
    let mut f = Fixture::new();
    f.add("one", "a", &["b"]);
    f.add("two", "b", &["a"]);
    f.add("three", "other", &["b"]);
    let cycle = f.report("a", 1);
    assert_eq!(cycle["dependencies"]["reason"], "cycle");
    assert_eq!(
        links(&cycle),
        [
            json!(["a", "b", null]),
            json!(["b", "a", "cycle"]),
            json!(["other", "b", null]),
        ]
    );
    f.add("alternative", "b", &[]);
    assert_eq!(f.report("a", 1)["edges"][0]["reason"], "ambiguous");
    f.bind("b", "two");
    fs::write(f.home.path().join("two"), "private details").unwrap();
    let changed = f.report("a", 1);
    assert_eq!(changed["edges"][0]["provider"]["plugin"], "two");
    assert_eq!(changed["edges"][0]["reason"], "missing");
    assert_eq!(changed["dependencies"]["reason"], "missing");
    f.registry.plugins.get_mut("two").unwrap().info.enabled = false;
    let disabled = f.report("a", 1);
    assert_eq!(disabled["edges"][0]["provider"]["plugin"], "two");
    assert_eq!(disabled["edges"][0]["reason"], "missing");
}

#[test]
fn a_denied_consumer_edge_breaks_a_cycle_until_the_grant_is_present() {
    let mut f = Fixture::new();
    f.add("base", "source", &[]);
    f.add("one", "a", &["source", "b"])
        .info
        .manifest
        .capabilities[0]
        .visibility = Visibility::Private;
    f.add("two", "b", &["a"]);
    assert_eq!(f.report("a", 1)["dependencies"]["reason"], "forbidden");
    assert_eq!(
        links(&f.report("source", 1)),
        [
            json!(["a", "source", null]),
            json!(["b", "a", "forbidden"]),
            json!(["a", "b", null]),
        ]
    );
    f.registry
        .plugins
        .get_mut("two")
        .unwrap()
        .info
        .grants
        .push("a".into());
    assert_eq!(f.report("a", 1)["dependencies"]["reason"], "cycle");
    assert_eq!(links(&f.report("source", 1))[2], json!(["a", "b", "cycle"]));
}

#[test]
fn a_wide_declaration_reports_the_count_beyond_the_visible_and_walk_budgets() {
    let mut f = Fixture::new();
    let names = (0..4200)
        .map(|i| format!("missing-{i}"))
        .collect::<Vec<_>>();
    let ids = names.iter().map(String::as_str).collect::<Vec<_>>();
    f.add("wide", "show", &ids);
    let report = f.report("show", 1);
    assert_eq!(report["edges"].as_array().unwrap().len(), 256);
    assert_eq!(report["omitted_edges"], 4200 - 256);
    assert_eq!(report["edges"][0]["reason"], "missing");
}
