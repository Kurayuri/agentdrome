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
