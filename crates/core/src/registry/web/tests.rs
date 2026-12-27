use super::*;
use crate::{Grants, Store};
use agentdrome_contracts::{Capability, Effect, Manifest, Visibility};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::Path,
};

fn program(home: &Path, id: &str, version: &str) -> (File, u64, String) {
    let manifest = Manifest::new(id, "Reader", "")
        .version(version)
        .requires("fixture.private")
        .capability(Capability::new(format!("{id}.query"), "Read", Effect::Read));
    let response = json!({"jsonrpc":"2.0","result":manifest,"id":1});
    let text = format!(
        r#"#!/bin/sh
read frame
case "$frame" in
    *'"method":"manifest"'*)
        echo {id} >> "$AGENTDROME_HOME/runs"
        echo '{response}';;
    *)
        echo '{{"jsonrpc":"2.0","id":2,"method":"host.call","params":{{"capability":"fixture.private","input":{{}}}}}}'
        read answer
        case "$answer" in
            *'"error":'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"accepted":false}}}}';;
            *) echo '{{"jsonrpc":"2.0","id":1,"result":{{"accepted":true}}}}';;
        esac;;
esac
"#
    );
    let path = home.join(id);
    fs::write(&path, &text).unwrap();
    (
        File::open(&path).unwrap(),
        text.len() as u64,
        hex::encode(Sha256::digest(text.as_bytes())),
    )
}

async fn core(home: &Path) -> std::sync::Arc<Core> {
    core_with_grants(home, Grants::default()).await
}

async fn core_with_grants(home: &Path, grants: Grants) -> std::sync::Arc<Core> {
    let store = Store::open(home).unwrap();
    let node = store.identity(None, Some("fixture")).unwrap();
    let owner = Manifest::new("owner", "Private", "").capability(
        Capability::new("fixture.private", "Private", Effect::Read).visibility(Visibility::Private),
    );
    let executable = home.join("owner");
    let response = json!({"jsonrpc":"2.0","result":owner,"id":1});
    crate::process::fixture::executable(
        &executable,
        format!("#!/bin/sh\nread frame\nprintf '%s\\n' '{response}'\n"),
    )
    .unwrap();
    Core::open(
        store,
        node,
        vec![crate::Bundled::fixture(executable, owner)],
        grants,
    )
    .await
    .unwrap()
}

fn binding(app: &str, instance: &str) -> Binding {
    Binding {
        app: app.to_owned(),
        instance: instance.to_owned(),
        capability: "fixture.private".into(),
        plugin: "owner".into(),
    }
}

async fn edit(core: &Core, target: &Binding, scope: Scope, remove: bool) -> Value {
    let make = || WebChange::Binding {
        target: target.clone(),
        scope,
        remove,
    };
    let review = core.web_change(make(), None, || Ok(())).await.unwrap();
    let result = core
        .web_change(make(), Some(&review), || Ok(()))
        .await
        .unwrap();
    assert_eq!(review, result);
    review
}

#[tokio::test]
async fn binding_preview_and_confirmation_show_only_affected_targets() {
    let temp = tempfile::tempdir().unwrap();
    let core = core(&temp.path().join("state")).await;
    let first = binding("first-app", "default");
    let second = binding("first-app", "other");
    let third = binding("second-app", "default");
    for target in [&first, &second, &third] {
        let plan = edit(&core, target, Scope::Target, false).await;
        assert_eq!(plan["bindings"], json!([target]));
        assert_eq!(plan["affected_bindings"], json!([]));
    }
    let plan = edit(&core, &first, Scope::Target, true).await;
    assert_eq!(plan["affected_bindings"], json!([first]));
    assert!(!plan.to_string().contains("other"));
    assert!(!plan.to_string().contains("second-app"));
    assert_eq!(core.web_plugins().await["bindings"], json!([second, third]));
    let disabling = WebChange::Enabled {
        id: "owner".into(),
        enabled: false,
    };
    let lifecycle = core.web_change(disabling, None, || Ok(())).await.unwrap();
    assert_eq!(lifecycle["affected_bindings"], json!([second, third]));
}

#[tokio::test]
async fn default_instance_and_application_approval_are_not_interchangeable() {
    for (policy, expected, other) in [
        (Grants::default(), Scope::Target, Scope::Application),
        (
            Grants::default().application_group(&["fixture.private"]),
            Scope::Application,
            Scope::Target,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let core = core_with_grants(&temp.path().join("state"), policy).await;
        let target = binding("first-app", "default");
        for remove in [false, true] {
            for scope in [other, Scope::Global] {
                let wrong = WebChange::Binding {
                    target: target.clone(),
                    scope,
                    remove,
                };
                assert!(core.web_change(wrong, None, || Ok(())).await.is_err());
            }
            edit(&core, &target, expected, remove).await;
        }
        assert_eq!(core.web_plugins().await["bindings"], json!([]));
    }
}

#[tokio::test]
async fn application_replaces_legacy_rows_only_within_selected_app() {
    let temp = tempfile::tempdir().unwrap();
    let grants = Grants::default().application_group(&["fixture.private"]);
    let core = core_with_grants(&temp.path().join("state"), grants).await;
    let previous = binding("first-app", "legacy");
    let untouched = binding("second-app", "legacy");
    let target = binding("first-app", "default");
    core.registry.write().await.config.bindings = vec![previous.clone(), untouched.clone()];
    let plan = edit(&core, &target, Scope::Application, false).await;
    assert_eq!(plan["replaced"], json!([previous]));
    assert_eq!(plan["affected_bindings"], json!([previous]));
    assert_eq!(
        core.web_plugins().await["bindings"],
        json!([untouched, target])
    );
}

async fn prepare(core: &Core, id: &str, version: &str) -> WebCandidate {
    let (file, size, sha) = program(core.store().home(), id, version);
    core.web_discover(file, size, &sha, None, || Ok(()))
        .await
        .unwrap()
}

async fn publish(core: &Core, id: &str, version: &str) {
    let program = prepare(core, id, version).await;
    let plan = core.web_program_plan(&program).await.unwrap();
    core.web_publish(program, &plan, || Ok(())).await.unwrap();
}

async fn allow(core: &Core, id: &str) {
    let change = || WebChange::Dependency {
        id: id.into(),
        capability: "fixture.private".into(),
        allow: true,
    };
    let plan = core.web_change(change(), None, || Ok(())).await.unwrap();
    core.web_change(change(), Some(&plan), || Ok(()))
        .await
        .unwrap();
}

#[tokio::test]
async fn digest_and_approval_gate_execution_and_publication() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let core = core(&home).await;
    let (file, size, _) = program(&home, "first", "1");
    assert!(
        core.web_discover(file, size, &"0".repeat(64), None, || panic!(
            "bad hash reached admission"
        ))
        .await
        .is_err()
    );
    let (file, size, sha) = program(&home, "first", "1");
    assert!(
        core.web_discover(file, size, &sha, None, || Err(changed()))
            .await
            .is_err()
    );
    assert!(!home.join("runs").exists());
    let candidate = prepare(&core, "first", "1").await;
    let plan = core.web_program_plan(&candidate).await.unwrap();
    assert!(
        core.web_publish(candidate, &plan, || Err(changed()))
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "first\n");
    assert!(core.registry.read().await.plugin("first").is_err());

    let candidate = prepare(&core, "first", "1").await;
    let plan = core.web_program_plan(&candidate).await.unwrap();
    let file = fs::read_dir(home.join("installed"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(file, "changed").unwrap();
    assert!(core.web_publish(candidate, &plan, || Ok(())).await.is_err());
    assert!(core.registry.read().await.plugin("first").is_err());
}

#[tokio::test]
async fn changing_releases_never_inherits_grants_or_changes_another_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let core = core(&home).await;
    for id in ["first", "second"] {
        publish(&core, id, "1").await;
        allow(&core, id).await;
    }
    publish(&core, "first", "2").await;
    assert!(
        core.registry
            .read()
            .await
            .plugin("first")
            .unwrap()
            .info
            .grants
            .is_empty()
    );
    allow(&core, "first").await;
    let plan = core.web_rollback("first", None, || Ok(())).await.unwrap();
    assert!(
        core.web_rollback("first", Some(&plan), || Err(changed()))
            .await
            .is_err()
    );
    core.web_rollback("first", Some(&plan), || Ok(()))
        .await
        .unwrap();
    let registry = core.registry.read().await;
    let first = &registry.plugin("first").unwrap().info;
    assert_eq!(first.manifest.version, "1");
    assert!(first.grants.is_empty() && !first.enabled);
    assert_eq!(
        registry.plugin("second").unwrap().info.grants,
        ["fixture.private"]
    );
    assert_eq!(
        fs::read_to_string(home.join("runs")).unwrap(),
        "first\nsecond\nfirst\n"
    );
}

#[tokio::test]
async fn revocation_denies_the_very_next_process_callback() {
    let temp = tempfile::tempdir().unwrap();
    let core = core(&temp.path().join("state")).await;
    publish(&core, "first", "1").await;
    let enable = || WebChange::Enabled {
        id: "first".into(),
        enabled: true,
    };
    let preview = core.web_change(enable(), None, || Ok(())).await.unwrap();
    core.web_change(enable(), Some(&preview), || Ok(()))
        .await
        .unwrap();
    async fn accepted(core: &Core) -> bool {
        core.invoke(Invoke::new("first.query", json!({})), crate::Origin::Local)
            .await
            .unwrap()
            .result["accepted"]
            .as_bool()
            .unwrap()
    }
    assert!(!accepted(&core).await);
    allow(&core, "first").await;
    assert!(accepted(&core).await);
    let revoke = || WebChange::Dependency {
        id: "first".into(),
        capability: "fixture.private".into(),
        allow: false,
    };
    let preview = core.web_change(revoke(), None, || Ok(())).await.unwrap();
    assert!(accepted(&core).await);
    core.web_change(revoke(), Some(&preview), || Ok(()))
        .await
        .unwrap();
    assert!(!accepted(&core).await);
}

#[tokio::test]
async fn distribution_checks_reverify_executability_bytes_and_presence_under_the_gate() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let core = core(&home).await;
    let generation = core.generation().await;
    let req = Invoke::new("fixture.private", Value::Null).app("test");
    for (id, epoch, effect) in [
        ("other", generation, Effect::Read),
        ("owner", generation + 1, Effect::Read),
        ("owner", generation, Effect::Write),
    ] {
        assert!(
            core.verify_web_distribution(&req, id, epoch, effect)
                .await
                .is_err()
        );
    }
    let check = || core.verify_web_distribution(&req, "owner", generation, Effect::Read);
    let verify = check().await.unwrap();
    let program = home.join("owner");
    {
        let _guard = core.registry.write().await;
        verify().unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(verify().is_err());
    }
    assert!(check().await.is_err());
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    verify().unwrap();
    fs::write(&program, "replacement").unwrap();
    assert!(verify().is_err());
    fs::remove_file(&program).unwrap();
    assert!(verify().is_err());
    assert!(check().await.is_err());
}

#[tokio::test]
async fn upload_stays_pinned_to_an_executable_explicitly_bound_program() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let core = core(&home).await;
    publish(&core, "first", "1").await;
    allow(&core, "first").await;
    let enable = || WebChange::Enabled {
        id: "first".into(),
        enabled: true,
    };
    let plan = core.web_change(enable(), None, || Ok(())).await.unwrap();
    core.web_change(enable(), Some(&plan), || Ok(()))
        .await
        .unwrap();
    let req = Invoke::new("first.query", Value::Null).app("test");
    let digest = core
        .registry
        .read()
        .await
        .installed_digest("first")
        .unwrap()
        .to_owned();
    let initial = core.generation().await;
    assert!(
        core.verify_web_binding(&req, "first", &digest, initial)
            .await
            .is_err()
    );
    let target = Binding {
        capability: "first.query".into(),
        plugin: "first".into(),
        ..binding("test", "default")
    };
    edit(&core, &target, Scope::Target, false).await;
    let current = core.generation().await;
    assert!(
        core.verify_web_binding(&req, "first", &digest, initial)
            .await
            .is_err()
    );
    assert!(
        core.verify_web_binding(&req, "first", &"0".repeat(64), current)
            .await
            .is_err()
    );
    let verify = core
        .verify_web_binding(&req, "first", &digest, current)
        .await
        .unwrap();
    let file = crate::registry::release::installed(&home, &digest);
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(verify().is_err());
    assert!(
        core.verify_web_binding(&req, "first", &digest, current)
            .await
            .is_err()
    );
}
