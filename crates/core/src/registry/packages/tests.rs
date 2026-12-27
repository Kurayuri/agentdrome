mod bindings;
mod pages;
mod recovery;
mod release;
mod seal;

use super::*;
use crate::{Grants, registry::Verified};
use agentdrome_contracts::{Capability, Effect, Invoke, Manifest, PluginSource, Visibility};
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;

const ID: &str = "tools";
const NODE: &str = "target";

#[derive(Default)]
struct Fixture {
    version: u64,
    extra_permission: bool,
    wrong_manifest: bool,
    mutate: bool,
    replace_entry: bool,
    local_meter: bool,
}

impl Fixture {
    fn build(self) -> Arc<PackageCandidate> {
        self.build_for(&[], &[])
    }

    fn build_for(self, apps: &[&str], instances: &[&str]) -> Arc<PackageCandidate> {
        let version = format!("{}.0.0", self.version);
        let mut meter = Manifest::new("meter", "Meter", "")
            .version(&version)
            .capability(Capability::new("meter.read", "Read", Effect::Read));
        meter.apps = apps.iter().map(|a| a.to_string()).collect();
        meter.instances = instances.iter().map(|i| i.to_string()).collect();
        if self.local_meter {
            meter = meter.capability(
                Capability::new("meter.local", "Local", Effect::Read).visibility(Visibility::Local),
            );
        }
        let mut actual = meter.clone();
        if self.wrong_manifest {
            actual.id = "different".to_owned();
        }
        let response = json!({"jsonrpc":"2.0","id":1,"result":actual});
        let action = if self.mutate {
            ": > \"$0.modified\""
        } else if self.replace_entry {
            "set -e; page=${0%/*}/../ui/page.html; /bin/cp -p \"$page\" \"$page.new\"; /bin/mv \"$page.new\" \"$page\""
        } else {
            ":"
        };
        let process = format!(
            r#"#!/bin/sh
read -r frame
printf 'once\n' >> "$AGENTDROME_HOME/discovery"
{action}
printf '%s\n' '{response}'
"#
        );
        let mut brief = Manifest::new("brief", "Brief", "")
            .version(&version)
            .requires("meter.read")
            .capability(Capability::new("brief.show", "Show", Effect::Read).inject("meter.read"));
        if self.extra_permission {
            brief = brief.permission("files.read");
        }
        let script = format!(
            "export function apply(ctx){{ctx.ad.handle('brief.show',()=>'{version}',{{inject:['meter.read']}})}}"
        );
        let mut files = BTreeMap::from([
            ("bin/meter".to_owned(), process.into_bytes()),
            ("scripts/brief.mjs".to_owned(), script.into_bytes()),
            ("ui/page.html".to_owned(), b"<p>Brief</p>".to_vec()),
        ]);
        let resources: Vec<_> = files
            .iter()
            .map(|(path, bytes)| json!({"path":path,"sha256":hex::encode(Sha256::digest(bytes))}))
            .collect();
        let manifest = json!({
            "format":1,"id":ID,"version":version,"minimum_host":"0.2.1",
            "components":[
                {"runtime":"process_v1","entry":"bin/meter","manifest":meter},
                {"runtime":"cordis","entry":"scripts/brief.mjs","manifest":brief}
            ],
            "navigation":[{"plugin":"brief","title":"Brief","capability":"brief.show","page":"ui/page.html","queries":["brief.show"]}],
            "resources":resources
        });
        files.insert(
            "manifest.json".to_owned(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        Arc::new(PackageCandidate::from_files(files).unwrap())
    }
}

fn install(version: u64) -> PackageChange {
    PackageChange::Install(
        Fixture {
            version,
            ..Default::default()
        }
        .build(),
    )
}

fn scripts_only(version: u64, owner: &str, name: &str) -> PackageChange {
    let package = Fixture {
        version,
        ..Default::default()
    }
    .build();
    let mut manifest = package.manifest().clone();
    manifest.id = owner.into();
    manifest.components.remove(0);
    manifest.components[0].manifest.id = name.into();
    manifest.navigation[0].plugin = name.into();
    manifest.resources.retain(|r| r.path != "bin/meter");
    let mut files: BTreeMap<_, _> = manifest
        .resources
        .iter()
        .map(|r| (r.path.clone(), package.resource(&r.path).unwrap().to_vec()))
        .collect();
    files.insert(
        "manifest.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    PackageChange::Install(Arc::new(PackageCandidate::from_files(files).unwrap()))
}

async fn load(store: &Store) -> Registry {
    Registry::load(store, vec![], &Grants::default())
        .await
        .unwrap()
}

async fn setup() -> (TempDir, Store, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("home")).unwrap();
    let registry = load(&store).await;
    (dir, store, registry)
}

async fn prepare(registry: &Registry, store: &Store, change: PackageChange) -> PreparedPackage {
    let plan = registry.package_plan(store, NODE, change).unwrap();
    let approved = plan.report.clone();
    plan.prepare(store, &approved, || Ok(())).await.unwrap()
}

async fn apply(registry: &mut Registry, store: &Store, change: PackageChange) -> Value {
    let prepared = prepare(registry, store, change).await;
    registry
        .publish_package(store, prepared.seal().await.unwrap(), || Ok(()))
        .unwrap()
}

fn enable(registry: &mut Registry, store: &Store, id: &str, enabled: bool) {
    let op = if enabled {
        "plugin.enable"
    } else {
        "plugin.disable"
    };
    registry
        .manage(store, &Invoke::new(op, json!({"id":id})), true)
        .unwrap();
}

#[tokio::test]
async fn only_explicit_approval_runs_discovery_and_registration_starts_disabled() {
    let (_dir, store, mut registry) = setup().await;
    let root = store.home().join("packages");
    let candidate = install(1);
    let plan = registry
        .package_plan(&store, NODE, candidate.clone())
        .unwrap();
    assert_eq!(plan.report["action"], "install");
    assert!(plan.drain.is_empty());
    let approved = plan.report.clone();
    drop(plan);
    assert!(!root.exists());
    let unapproved = registry
        .package_plan(&store, NODE, candidate.clone())
        .unwrap();
    assert!(
        unapproved
            .prepare(&store, &json!({}), || panic!("unapproved"))
            .await
            .is_err()
    );
    let denied = registry
        .package_plan(&store, NODE, candidate.clone())
        .unwrap();
    assert!(
        denied
            .prepare(&store, &approved, || Err(changed()))
            .await
            .is_err()
    );
    assert!(!root.exists());
    let prepared = prepare(&registry, &store, candidate).await;
    assert!(registry.plugins.is_empty());
    assert_eq!(prepared.candidate().plugins.len(), 2);
    assert_eq!(
        registry
            .publish_package(&store, prepared.seal().await.unwrap(), || Ok(()))
            .unwrap(),
        approved
    );
    assert_eq!(registry.package_list()["packages"][0]["id"], ID);
    for id in ["meter", "brief"] {
        assert_eq!(registry.package_owner(id), Some(ID));
        assert!(registry.ensure_standalone_plugin(id).is_err());
        assert!(!registry.plugin(id).unwrap().info.enabled);
        enable(&mut registry, &store, id, true);
    }
    let restarted = load(&store).await;
    let program = &restarted.plugin("brief").unwrap().program;
    let Verified::Cordis(script) = program.verify(PluginSource::Installed).unwrap() else {
        panic!()
    };
    assert_eq!(script.id, "brief");
    assert_eq!(
        script.entry,
        root.join(approved["sha256"].as_str().unwrap())
            .join("scripts/brief.mjs")
    );
    assert_eq!(restarted.plugin("meter").unwrap().info.status, "ready");
    assert!(!store.home().join("discovery").exists());
    assert!(!store.home().join("cordis").exists());
}

#[tokio::test]
async fn discovery_drift_or_unlisted_writes_leave_no_live_changes() {
    let (_dir, store, registry) = setup().await;
    for (mutate, replace_entry) in [(false, false), (true, false), (false, true)] {
        let bytes = Fixture {
            version: 1,
            wrong_manifest: !mutate && !replace_entry,
            mutate,
            replace_entry,
            ..Default::default()
        }
        .build();
        let plan = registry
            .package_plan(&store, NODE, PackageChange::Install(bytes))
            .unwrap();
        let approved = plan.report.clone();
        assert!(plan.prepare(&store, &approved, || Ok(())).await.is_err());
        assert!(load(&store).await.plugins.is_empty());
        assert_eq!(
            fs::read_dir(store.home().join("packages")).unwrap().count(),
            0
        );
    }
}
