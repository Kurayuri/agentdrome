use super::*;
use crate::management::authority::Delegation;

#[test]
fn default_approvals_cannot_change_application_bindings_or_proxy_content() {
    let grant = |name: &str| Delegation {
        scopes: [name.to_owned()].into(),
        ..Default::default()
    };
    for id in [
        "plugins.bind",
        "plugins.unbind",
        "plugins.bind_application",
        "plugins.unbind_application",
        "plugins.filters",
        "plugins.content",
    ] {
        let action = ACTIONS.iter().find(|a| a.id == id).unwrap();
        let target = Scope::from_input(action, &json!({"app":"codex"})).unwrap();
        let instance = matches!(id, "plugins.bind" | "plugins.unbind");
        let permission = action.permission;
        for (suffix, permitted) in [
            ("", true),
            (":codex", !instance),
            (":codex:default", instance),
            (":codex:desktop", false),
            (":agy", false),
        ] {
            assert_eq!(
                grant(&format!("{permission}{suffix}")).permits(action, &target),
                permitted,
                "{id} via {permission}{suffix}"
            );
        }
        assert_eq!(
            Scope::from_input(action, &json!({"app":"codex","instance":"desktop"})).is_ok(),
            instance
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn default_package_binding_fixes_the_target_and_requires_unscoped_global_permission() {
    let action = ACTIONS
        .iter()
        .find(|a| a.id == "plugins.bind_default")
        .unwrap();
    let input = json!({"plugin":"brief","capability":"brief.show"});
    let selected = Scope::from_input(action, &input).unwrap();
    for (permission, expected) in [
        ("plugins.global", true),
        ("plugins.global:codex", false),
        ("plugins.bind", false),
        ("plugins.bind:codex:default", false),
    ] {
        let grant = Delegation {
            scopes: [permission.to_owned()].into(),
            ..Default::default()
        };
        assert_eq!(grant.permits(action, &selected), expected, "{permission}");
    }
    for (name, value) in [
        ("app", "codex"),
        ("instance", "default"),
        ("plugin", ""),
        ("capability", "*"),
    ] {
        let mut extra = input.clone();
        extra[name] = json!(value);
        assert!(binding::change(action, &selected, extra).is_err(), "{name}");
    }
    let WebChange::Binding {
        target,
        scope,
        remove,
    } = binding::change(action, &selected, input).unwrap()
    else {
        panic!("expected binding")
    };
    assert_eq!(scope, agentdrome_contracts::BindingScope::Global);
    assert!(!remove);
    assert_eq!(target.app, "");
    assert_eq!(target.instance, "default");
    let ordinary = ACTIONS
        .iter()
        .find(|a| a.id == "plugins.global_bind")
        .unwrap();
    assert!(binding::change(ordinary, &selected, json!(target)).is_err());
}
