use super::*;

#[test]
fn management_never_accepts_a_client_command_profile_or_credential() {
    let id = Uuid::new_v4().to_string();
    for parameter in [
        "args",
        "command",
        "binary",
        "home",
        "instance",
        "path",
        "env",
        "callback",
        "verification_url",
        "user_code",
        "auth",
        "api_key",
        "access_token",
        "kind",
        "custody",
    ] {
        let mut create = json!({"app":"codex","name":"fixture"});
        let mut target = json!({"app":"codex","id":id,"revision":1});
        let mut session = json!({"app":"codex","attempt_id":id});
        for value in [&mut create, &mut target, &mut session] {
            value[parameter] = json!("unexpected");
        }
        assert!(decode::<New>(create).is_err());
        assert!(decode::<Target>(target).is_err());
        assert!(decode::<Session>(session).is_err());
    }
    assert!(accounts::spec("external").is_err());
    assert!(accounts::spec("demo-cli").is_err());
}

#[test]
fn only_the_list_is_passive_and_login_challenges_require_recent_verification() {
    for action in Login.actions() {
        assert!(action.app_scoped && !action.scoped && !action.local_only);
        let scope = contract::Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        let grant = |suffix: &str| authority::Delegation {
            scopes: [format!("{}:{suffix}", action.permission)]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        assert!(grant("codex").permits(action, &scope));
        assert!(!grant("agy").permits(action, &scope));
        assert!(!grant("codex:default").permits(action, &scope));
        match action.id {
            "login.list" => {
                assert!(action.query() && !action.verified() && action.permission == "login.read")
            }
            "login.status" => {
                assert!(action.query() && action.verified() && action.permission == "login.manage")
            }
            "login.cancel" => assert!(
                !action.query() && !action.verified() && action.permission == "login.manage"
            ),
            _ => {
                assert!(!action.query() && action.verified() && action.permission == "login.manage")
            }
        }
    }
}
