use super::*;

const APPS: &[&str] = &["alpha", "beta"];
const INSTANCES: &[&str] = &["default", "other"];

fn scoped(version: u64, apps: &[&str], instances: &[&str]) -> PackageChange {
    PackageChange::Install(
        Fixture {
            version,
            ..Default::default()
        }
        .build_for(apps, instances),
    )
}

async fn bound(app: &str, instance: &str) -> (TempDir, Store, Registry) {
    let (dir, store, mut registry) = setup().await;
    apply(&mut registry, &store, scoped(1, APPS, INSTANCES)).await;
    enable(&mut registry, &store, "meter", true);
    let request = Invoke::new(
        "plugin.bind",
        json!({"capability":"meter.read","plugin":"meter","app":app,"instance":instance}),
    );
    registry.manage(&store, &request, true).unwrap();
    assert_eq!(registry.config.bindings.len(), 1);
    assert_eq!(registry.config.bindings[0].app, app);
    assert_eq!(registry.config.bindings[0].instance, instance);
    (dir, store, registry)
}

#[tokio::test]
async fn wildcard_bindings_survive_compatible_updates_and_rollback() {
    for (app, instance) in [("", ""), ("alpha", ""), ("", "other")] {
        let (_dir, store, mut registry) = bound(app, instance).await;
        let expected = registry.config.bindings.clone();
        for change in [
            scoped(2, APPS, INSTANCES),
            PackageChange::Rollback(ID.into()),
        ] {
            apply(&mut registry, &store, change).await;
            registry = load(&store).await;
            assert_eq!(registry.config.bindings, expected);
            assert!(registry.plugin("meter").unwrap().info.enabled);
        }
    }
}

#[tokio::test]
async fn a_wildcard_cannot_silently_drop_or_extend_bound_targets() {
    let (_dir, store, registry) = bound("", "").await;
    for change in [
        scoped(2, &["alpha"], INSTANCES),
        scoped(2, APPS, &["default"]),
        scoped(2, &[], INSTANCES),
        scoped(2, APPS, &[]),
        scoped(2, &[], &[]),
    ] {
        assert!(registry.package_plan(&store, NODE, change).is_err());
    }
    assert_eq!(load(&store).await.config.bindings, registry.config.bindings);
}

#[tokio::test]
async fn explicit_targets_must_still_be_supported() {
    let (_dir, store, registry) = bound("alpha", "other").await;
    for change in [
        scoped(2, &["beta"], INSTANCES),
        scoped(2, APPS, &["default"]),
    ] {
        assert!(registry.package_plan(&store, NODE, change).is_err());
    }
    let compatible = scoped(2, &["alpha"], &["other"]);
    assert!(registry.package_plan(&store, NODE, compatible).is_ok());
}

#[tokio::test]
async fn default_choice_follows_the_approved_package_manifest() {
    use crate::{Core, WebChange};
    use agentdrome_contracts::{Binding, BindingScope};

    for (apps, instances, allowed) in [
        (APPS, INSTANCES, false),
        (&[][..], &["other"][..], false),
        (&[][..], INSTANCES, true),
    ] {
        let (_dir, store, mut registry) = setup().await;
        let node = store.identity(None, Some("packages")).unwrap();
        apply(&mut registry, &store, scoped(1, apps, instances)).await;
        enable(&mut registry, &store, "meter", true);
        let core = Core::assemble(store, node, registry, Grants::default());
        let plugins = core.web_plugins().await;
        let meter = plugins["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "meter")
            .unwrap();
        assert_eq!(meter["capabilities"][0]["default_bindable"], allowed);
        let change = WebChange::Binding {
            target: Binding {
                capability: "meter.read".into(),
                plugin: "meter".into(),
                app: String::new(),
                instance: "default".into(),
            },
            scope: BindingScope::Global,
            remove: false,
        };
        assert_eq!(
            core.web_change(change, None, || Ok(())).await.is_ok(),
            allowed
        );
    }
}
