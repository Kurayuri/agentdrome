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
    value["settings"] = json!([null, ["--model", "demo"]]);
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

#[test]
fn legacy_uuids_keep_their_database_keys_and_profile_locations() {
    let (tmp, spec, root) = setup("agy");
    let raw = "00112233445566778899AABBCCDDEEFF";
    let canonical = Uuid::parse_str(raw).unwrap().to_string();
    let value = json!({"mode":"account","account_id":raw,"home":account_dir(&root,raw)});
    assert!(Selection::parse(spec, tmp.path(), value.clone(), Some(raw), None).is_ok());
    assert!(Selection::parse(spec, tmp.path(), value, Some(&canonical), None).is_err());
    let home = provider_dir(&root, raw, 7);
    ensure_private_dir(&home).unwrap();
    let plan = LaunchPlan {
        binary: "/example".into(),
        default_home: None,
        user_home: None,
        profile: json!({"mode":"provider","provider_id":raw,"home":home,"revision":7,
            "provider":{"id":raw,"app":"agy","revision":7,"protocol":"gemini",
            "base_url":"https://example.invalid","api_key":"synthetic"}}),
    };
    let selected = Selection::from_host(spec, tmp.path(), &plan, None, None).unwrap();
    assert!(matches!(selected,Selection::Provider{provider_id,..} if provider_id==raw));
}

#[test]
fn default_environment_matches_the_clients_authentication_modes() {
    for spec in agentdrome_native_spec::ADAPTERS {
        let plan = LaunchPlan {
            binary: "/example".into(),
            user_home: None,
            default_home: Some("/example/home".into()),
            profile: json!({"mode":"default"}),
        };
        let selection =
            Selection::from_host(spec, Path::new("/example"), &plan, None, None).unwrap();
        let mut cmd = Command::new(&plan.binary);
        cmd.env("OPENAI_API_KEY", "synthetic")
            .env("DEMO_API_KEY", "synthetic");
        selection.apply(spec, &mut cmd, &plan, false, &[]).unwrap();
        for key in ["OPENAI_API_KEY", "DEMO_API_KEY"] {
            let kept = cmd
                .get_envs()
                .any(|(name, value)| name == key && value.is_some());
            assert_eq!(kept, spec.account("api_key", "local"));
        }
    }
}
