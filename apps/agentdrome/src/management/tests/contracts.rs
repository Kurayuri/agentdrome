use super::*;

#[tokio::test]
async fn untrusted_envelopes_cannot_supply_an_administrator_or_enter_the_cli() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "local", Role::Standalone).await?;
    let id = &app.core.node.id;
    let fabricated = actor(id);
    let discover = request(id, json!({"type":"discover"}));
    for field in ["actor", "session", "verified_until", "cli", "operator"] {
        let mut body = discover.clone();
        body[field] = json!(fabricated);
        assert_eq!(error(decode::<Request>(body)), "invalid_request");
    }
    assert_eq!(
        error(management::web(&app, fabricated.admin(), discover.clone()).await),
        "unauthorized"
    );
    let mut incompatible = discover.clone();
    incompatible["version"] = json!(VERSION + 1);
    assert_eq!(
        error(management::check_request(&decode(incompatible)?)),
        "upgrade_required"
    );
    assert_eq!(
        error(management::check_request(&decode(request(
            "",
            json!({"type":"discover"})
        ))?)),
        "invalid_request"
    );
    for extra in ["action", "input", "principal", "node", "generation"] {
        let mut command = json!({"type":"confirm", "id":Uuid::new_v4(), "ticket":"x"});
        command[extra] = json!("injected");
        assert_eq!(
            error(decode::<Request>(request(id, command))),
            "invalid_request"
        );
    }
    let relay = json!({"actor": fabricated, "request": discover});
    assert_eq!(
        error(management::peer(&app, id, relay.clone()).await),
        "forbidden"
    );
    for cli in [false, true] {
        assert_eq!(
            error(app.dispatch(Rpc::new(METHOD, relay.clone()), cli).await),
            "forbidden"
        );
    }
    assert!(app.management.journal()?.entries.is_empty());
    Ok(())
}

#[test]
fn peer_assertions_permissions_and_resource_scope_are_strict() -> Result<()> {
    let hub = Uuid::new_v4().to_string();
    let valid = actor(&hub);
    valid.validate_peer(&hub)?;
    assert_eq!(
        error(valid.validate_peer(&Uuid::new_v4().to_string())),
        "forbidden"
    );
    for (field, value) in [
        ("generation", json!(0)),
        ("session", json!("cli")),
        ("verified_until", json!(-1)),
        ("verified_until", json!(now() + 3600)),
    ] {
        let mut body = json!(valid);
        body[field] = value;
        assert_eq!(
            error(decode::<Actor>(body)?.validate_peer(&hub)),
            "forbidden"
        );
    }
    let mut forged = valid.clone();
    forged.owner.operator = "admin".into();
    assert_eq!(error(forged.validate_peer(&hub)), "forbidden");
    let def = Action::new("test.read", "read", "test.read", Risk::SensitiveRead).scoped();
    assert!(def.query() && def.verified());
    let scope = Scope::from_input(&def, &json!({"app":"editor"}))?;
    assert_eq!(scope.app, "editor");
    assert_eq!(scope.instance, "default");
    for invalid in [
        json!({"input":{"app":"editor"}}),
        json!({"app":"editor","instance":"*"}),
        json!({"app":"a:b"}),
        json!({"app":"editor","instance":"../other"}),
        json!(null),
    ] {
        assert_eq!(error(Scope::from_input(&def, &invalid)), "invalid_request");
    }
    for scope in [
        "delegation.manage",
        "unknown.action",
        "collection.read:*:*",
        "collection.read:editor:default",
        "collection.write:",
        "collection.write:editor",
    ] {
        assert_eq!(
            error(authority::validate(&BTreeSet::from([scope.to_owned()]))),
            "invalid_request"
        );
    }
    assert!(
        Delegation::default()
            .replace(None, BTreeSet::from(["collection.read".into()]))
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn an_enrolled_console_rejects_old_schedule_previews_and_retains_cli_automation() -> Result<()>
{
    use crate::local::Principal;
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "schedule", Role::Standalone).await?;
    let store = app.core.store();
    let controls = &app.management.console()?.controls;
    let change = json!({"action":"pause","revision":0,"paused":true});
    let previous = controls
        .web(store, Principal::Temporary, change.clone())?
        .body;
    // A registration record alone must restrict the legacy route, even if
    // malformed. No synthetic credential is accepted by the real identity gate.
    store.set("console.identity.v1", &json!({"invalid":true}))?;
    let confirm = json!({"action":"confirm","operation_id":previous.operation_id});
    assert_eq!(
        error(controls.web(store, Principal::Temporary, confirm)),
        "forbidden"
    );
    assert_eq!(
        error(controls.web(store, Principal::Temporary, change.clone())),
        "forbidden"
    );
    assert_eq!(controls.collection(store)?["settings"]["revision"], 0);
    let mut altered = controls.managed_schedule(store, change.clone(), None)?;
    altered["after"]["effective"]["quota"] = json!(true);
    assert_eq!(
        error(controls.managed_schedule(store, change.clone(), Some((&altered, None)))),
        "conflict"
    );
    assert_eq!(controls.collection(store)?["settings"]["revision"], 0);
    let result = controls.cli(store, json!({"command":change,"apply":true}))?;
    assert_eq!(result["result"]["paused"], true);
    assert_eq!(controls.collection(store)?["settings"]["revision"], 1);
    Ok(())
}

#[test]
fn management_grants_distinguish_applications_from_named_instances() -> Result<()> {
    let one = Action::new("test.one", "one", "same.permission", Risk::Read).scoped();
    let all = Action::new("test.app", "all", "same.permission", Risk::Read).application();
    let global = Action::new("test.global", "global", "same.permission", Risk::Read);
    let grant = |s: &str| Delegation {
        scopes: BTreeSet::from([s.into()]),
        ..Default::default()
    };
    let target = Scope::from_input(&all, &json!({"app":"codex"}))?;
    let other = Scope::from_input(&all, &json!({"app":"agy"}))?;
    let desktop = Scope::from_input(&one, &json!({"app":"codex","instance":"desktop"}))?;
    assert!(Scope::from_input(&all, &json!({"app":"codex","instance":"desktop"})).is_err());
    assert!(Scope::from_input(&all, &json!({"app":"*"})).is_err());
    for (token, expected) in [
        ("same.permission", [true, true, true, true, true]),
        ("same.permission:codex", [false, true, false, false, false]),
        (
            "same.permission:codex:default",
            [false, false, false, true, false],
        ),
        (
            "same.permission:codex:desktop",
            [false, false, false, false, true],
        ),
        ("same.permission:codex:default:extra", [false; 5]),
        ("same.permission:codex:", [false; 5]),
        ("same.permission:codex:*", [false; 5]),
    ] {
        let d = grant(token);
        assert_eq!(
            [
                d.permits(&global, &Scope::default()),
                d.permits(&all, &target),
                d.permits(&all, &other),
                d.permits(&one, &target),
                d.permits(&one, &desktop)
            ],
            expected
        );
        assert_eq!(authority::visible(Some(&d), &all), expected[1]);
        assert_eq!(
            authority::visible(Some(&d), &one),
            expected[3] || expected[4]
        );
    }
    Ok(())
}
