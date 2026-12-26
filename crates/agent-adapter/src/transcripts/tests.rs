use super::*;

#[test]
fn excludes_other_directories_and_external_links() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let temp = directory.path().canonicalize().unwrap();
    let account = temp.join(format!("account-{}", "a".repeat(64)));
    let api = temp.join(format!("profile-{}-17", "b".repeat(24)));
    fs::create_dir_all(account.join(".gemini")).unwrap();
    fs::create_dir_all(api.join(".gemini")).unwrap();
    fs::create_dir_all(temp.join("account-backup/.gemini")).unwrap();
    symlink(&account, temp.join(format!("account-{}", "c".repeat(64)))).unwrap();
    let linked = temp.join(format!("profile-{}-18", "b".repeat(24)));
    fs::create_dir(&linked).unwrap();
    symlink(&account, linked.join(".gemini")).unwrap();
    let ctx = Context::for_test(&temp);
    let codex = list(&ctx, "codex").unwrap();
    let agy = list(&ctx, "agy").unwrap();
    assert_eq!(codex["roots"], json!([account]));
    assert_eq!(
        agy["roots"],
        json!([account.join(".gemini"), api.join(".gemini")])
    );
}

const ACCOUNT: &str = "ABCDEF0123456789ABCDEF0123456789";
const PROFILE: &str = "account-3a6926f607353577a7979fa9b6182999ca9105aa5c61a24a6dcb108c54d22e3e";
const INSTANCE: &str = "e54ed134-29e9-4573-a9f7-e1b199930527";
const PROVIDER: &str = "dfa25231-6f53-4120-b9e2-8f24b58de6e9";
const ALIAS: &str = "agentdrome_8425757e5a93fde677dc";

fn account(ctx: &Context, app: &str) -> Native {
    let metadata = json!({"app":app,"kind":"native","custody":"local","id":ACCOUNT});
    Native::from_metadata(ctx, app, ACCOUNT, &metadata).unwrap()
}

#[test]
fn old_account_provider_and_helper_digests_remain_byte_compatible() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::for_test(temp.path());
    let directory = temp.path().join(INDEX);
    ensure_private_dir(&directory).unwrap();
    let profile = account(&ctx, "codex");
    fs::create_dir(profile.home()).unwrap();
    let cases = [
        (
            PROFILE,
            None,
            None,
            "89aea4f0491555a4fb1f7a3b7b32f7b13afabba1ad9f553fcaa50367de259e5c",
        ),
        (
            PROFILE,
            Some(PROVIDER),
            None,
            "b58d255868654f5b31091f217e4a77cb3c8484eb11ae3a1fd5a0720b90543a43",
        ),
        (
            "",
            Some(PROVIDER),
            Some(ALIAS),
            "eea1cbb5c79489612bd70bc265f8244795fb1ac4ed763955ced666cd95c225c4",
        ),
    ];
    for (key, provider, alias, digest) in cases {
        let row = json!([key, {"since":17,"account_ref":ACCOUNT,"provider_ref":provider,
            "provider_revision":provider.map(|_|4),"alias":alias}]);
        let path = directory.join(format!("{digest}.json"));
        let bytes = serde_json::to_vec(&row).unwrap();
        fs::write(&path, &bytes).unwrap();
        let old: Source = serde_json::from_value(row.clone()).unwrap();
        old.validate("codex").unwrap();
        assert_eq!(old.revision().unwrap(), digest);
        assert_eq!(serde_json::to_value(&old).unwrap(), row);
        if provider.is_none() {
            launch(&ctx, "codex", profile.launch(), None).unwrap();
        }
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let result = list(&ctx, "codex").unwrap();
    assert_eq!(result["deferred"], 0);
    assert_eq!(
        result["sources"][0]["bindings"].as_array().unwrap().len(),
        2
    );
    assert_eq!(result["default_bindings"][0]["alias"], ALIAS);
    assert!(!result.to_string().contains("instance_ref"));
}

#[test]
fn named_launch_records_a_distinct_first_selection_per_instance() {
    for app in ["codex", "agy"] {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::for_test(temp.path());
        let profile = account(&ctx, app);
        let id = Uuid::parse_str(INSTANCE).unwrap();
        let plan = named(&ctx, app, &profile, id).unwrap();
        assert_eq!(plan["instance_id"], INSTANCE);
        assert!(!profile.home().exists());
        let revision = "9717c8b76e5ad60fe8f2c1b54c554810011e3e2cef0cbb1a8c5094ceb3f01756";
        let path = temp.path().join(INDEX).join(format!("{revision}.json"));
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        saved[1]["since"] = json!(123);
        atomic_json(&path, &saved).unwrap();
        assert_eq!(named(&ctx, app, &profile, id).unwrap(), plan);
        fs::create_dir_all(profile.home().join(".gemini")).unwrap();
        let reply = list(&ctx, app).unwrap();
        assert_eq!(reply["schema"], 2);
        assert_eq!(reply["deferred"], 0);
        let item = &reply["sources"][0]["bindings"][0];
        assert_eq!(item["config_revision"], revision);
        assert_eq!(item["instance_ref"], INSTANCE);
        assert_eq!(item["account_ref"], ACCOUNT);
        assert_eq!(item["since"], 123);
        assert_eq!(item["evidence"], "selected");
        assert!(item["provider_ref"].is_null() && item["alias"].is_null());
        named(&ctx, app, &profile, Uuid::new_v4()).unwrap();
        launch(&ctx, app, profile.launch(), None).unwrap();
        let replies = list(&ctx, app).unwrap();
        let bindings = replies["sources"][0]["bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 3);
        assert!(bindings.contains(item));
        assert_eq!(
            bindings
                .iter()
                .filter(|b| b.get("instance_ref").is_some())
                .count(),
            2
        );
        assert_eq!(replies["default_bindings"], json!([]));
    }
}

#[test]
fn invalid_instance_claims_cannot_enter_the_index_or_transfer() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::for_test(temp.path());
    let profile = account(&ctx, "codex");
    let mut forged = profile.launch();
    forged["instance_id"] = json!(INSTANCE);
    assert!(launch(&ctx, "codex", forged, None).is_err());
    assert!(named(&ctx, "codex", &profile, Uuid::nil()).is_err());
    assert!(!temp.path().join(INDEX).exists());
    let binding = json!({"account_ref":ACCOUNT,"since":1,"instance_ref":INSTANCE});
    for id in [
        Value::Null,
        json!(false),
        json!(Uuid::nil()),
        json!("invalid"),
        json!(INSTANCE.to_uppercase()),
        json!(INSTANCE.replace('-', "")),
    ] {
        let mut wrong = binding.clone();
        wrong["instance_ref"] = id;
        assert!(serde_json::from_value::<Source>(json!([PROFILE, wrong])).is_err());
    }
    let mut undated = binding.clone();
    undated["since"] = json!(0);
    let mut provider = binding.clone();
    provider["provider_ref"] = json!(PROVIDER);
    provider["provider_revision"] = json!(4);
    let mut alias = provider.clone();
    alias["alias"] = json!(ALIAS);
    let api = "profile-8425757e5a93fde677dc2891-4";
    let wrong_account = format!("account-{}", "a".repeat(64));
    for (key, claim, app) in [
        ("", &binding, "codex"),
        ("", &alias, "codex"),
        (PROFILE, &undated, "codex"),
        (PROFILE, &provider, "codex"),
        (PROFILE, &alias, "codex"),
        (api, &provider, "agy"),
        (&wrong_account, &binding, "agy"),
    ] {
        let bad: Source = serde_json::from_value(json!([key, claim])).unwrap();
        assert!(bad.validate(app).is_err());
        assert!(bad.record(temp.path(), app).is_err());
    }
    // A self-consistent filename does not make an alias a named account.
    let bad: Source = serde_json::from_value(json!(["", alias])).unwrap();
    let directory = temp.path().join(INDEX);
    ensure_private_dir(&directory).unwrap();
    let file = directory.join(format!("{}.json", bad.revision().unwrap()));
    atomic_json(&file, &bad).unwrap();
    fs::create_dir(profile.home()).unwrap();
    named(&ctx, "codex", &profile, Uuid::parse_str(INSTANCE).unwrap()).unwrap();
    assert!(sources(temp.path(), "codex").is_err());
    let unknown = list(&ctx, "codex").unwrap();
    assert_eq!(unknown["deferred"], 1);
    assert_eq!(unknown["sources"][0]["bindings"], json!([]));
    assert_eq!(unknown["default_bindings"], json!([]));
}
