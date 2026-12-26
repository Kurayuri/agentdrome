use super::*;
use agentdrome_native_spec::lookup;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::{TempDir, tempdir};

fn setup(app: &str) -> (TempDir, &'static Adapter, PathBuf) {
    let tmp = tempdir().unwrap();
    let adapter = lookup(app).unwrap();
    let root = tmp.path().join("data").join(adapter.owner);
    fs::create_dir(root.parent().unwrap()).unwrap();
    ensure_private_dir(&root).unwrap();
    (tmp, adapter, root)
}

#[test]
fn explicit_target_must_match_account_mode_id_owner_and_arguments() {
    let (tmp, spec, root) = setup("codex");
    let id = Uuid::new_v4().to_string();
    let home = account_dir(&root, &id);
    let value = json!({"mode":"account","home":home,"account_id":id});
    let valid = |profile| Selection::parse(spec, tmp.path(), profile, Some(&id), None).is_ok();
    assert!(valid(value.clone()));
    assert!(!valid(json!({"mode":"default"})));
    assert!(!valid(json!({"mode":"default","home":home})));
    let other = Uuid::new_v4().to_string();
    assert!(!valid(
        json!({"mode":"account","home":account_dir(&root,&other),"account_id":other})
    ));
    for (key, replacement) in [
        (
            "home",
            json!(
                root.parent()
                    .unwrap()
                    .join("another")
                    .join(home.file_name().unwrap())
            ),
        ),
        ("account_id", json!(other)),
        ("model", json!("--help")),
        ("instance_id", json!(Uuid::new_v4())),
        ("settings", json!({"args":["--no-alt-screen"]})),
        ("provider", json!({"api_key":"synthetic"})),
        ("env", json!({"OTHER":"value"})),
        ("argv", json!(["unexpected"])),
        ("binary", json!("/different/command")),
    ] {
        let mut changed = value.clone();
        changed[key] = replacement;
        assert!(!valid(changed), "{key}");
    }
    assert!(!home.exists());
    symlink(&root, &home).unwrap();
    assert!(!valid(value.clone()));
    fs::remove_file(&home).unwrap();
    ensure_private_dir(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(!valid(value));
}

#[test]
fn an_instance_rechecks_the_registered_options_and_does_not_accept_a_second_model() {
    let (tmp, spec, root) = setup("agy");
    let instance = Uuid::new_v4();
    let account = Uuid::new_v4().to_string();
    let mut value = json!({"mode":"account","home":account_dir(&root,&account),"account_id":account,
        "instance_id":instance,"settings":{"args":["--model","demo","--sandbox"]}});
    let valid = |profile| Selection::parse(spec, tmp.path(), profile, None, Some(instance)).is_ok();
    assert!(valid(value.clone()));
    value["model"] = json!("second");
    assert!(!valid(value.clone()));
    value["model"] = Value::Null;
    value["settings"]["args"] = json!(["--no-alt-screen"]);
    assert!(!valid(value.clone()));
    value["settings"] = Value::Null;
    assert!(!valid(value));
}

#[test]
fn provider_selection_is_revision_scoped_and_credentials_only_come_from_the_host() {
    let (tmp, spec, root) = setup("agy");
    let id = Uuid::new_v4().to_string();
    let home = provider_dir(&root, &id, 3);
    ensure_private_dir(&home).unwrap();
    let selection = json!({"mode":"provider","provider_id":id,"revision":3,"home":home});
    let valid = |p| Selection::parse(spec, tmp.path(), p, None, None).is_ok();
    assert!(valid(selection.clone()));
    let mut plan = LaunchPlan {
        binary: "/example".into(),
        user_home: None,
        default_home: None,
        profile: selection,
    };
    let checked =
        |plan: &LaunchPlan| Selection::from_host(spec, tmp.path(), plan, None, None).is_ok();
    assert!(!checked(&plan));
    plan.profile["provider"] = json!({"id":id,"app":"agy","revision":3,"protocol":"gemini",
        "base_url":"https://example.invalid","api_key":"synthetic"});
    assert!(!valid(plan.profile.clone()));
    assert!(checked(&plan));
    plan.profile["provider"]["protocol"] = json!("responses");
    assert!(!checked(&plan));
    plan.profile["provider"]["protocol"] = json!("gemini");
    plan.profile["provider"]["revision"] = json!(4);
    assert!(!checked(&plan));
    plan.profile["revision"] = json!(4);
    assert!(!checked(&plan));
}
