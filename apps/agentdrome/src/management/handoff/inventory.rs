//! Inventory uses only the installed, previously reviewed manifests. Listing
//! candidates never executes a plugin or exports an application snapshot.
use super::{Context, Family, changed, distribution};
use agentdrome_contracts::{Invoke, Outcome};
use serde_json::{Value, json};

pub(super) async fn owner(
    ctx: &Context<'_>,
    family: &Family,
    app: Option<&str>,
    generation: u64,
) -> Outcome<String> {
    // Sync has per-application routes, but only a single queue. The core
    // verifies that *all* routes share this owner before a single page moves.
    let route = if family.id == "sync" {
        "codex"
    } else {
        app.unwrap_or_default()
    };
    let req = Invoke::new(family.members[0], json!({})).app(route);
    ctx.app.core.transfer_owner(&req, generation).await
}

fn contains(array: &Value, item: &str) -> bool {
    array
        .as_array()
        .is_some_and(|values| values.iter().any(|v| v == item))
}

fn supports(info: &Value, family: &Family, app: Option<&str>) -> bool {
    let Some(capabilities) = info["capabilities"].as_array() else {
        return false;
    };
    if info["status"] == "failed" || app.is_some_and(|app| info["apps"] != json!([app])) {
        return false;
    }
    family
        .members
        .iter()
        .chain(family.additional)
        .chain([&family.export, &family.restore])
        .all(|id| capabilities.iter().any(|cap| cap["id"] == *id))
}

fn describe(plugin: &Value, family: &Family) -> Value {
    let missing = family
        .grants
        .iter()
        .copied()
        .filter(|id| !contains(&plugin["grants"], id) || !contains(&plugin["requires"], id))
        .collect::<Vec<_>>();
    let enabled = plugin["enabled"] == true;
    let selectable = if family.id == "managed" && plugin["builtin"] == true {
        enabled
    } else {
        !enabled
    };
    json!({"id":plugin["id"],"name":plugin["name"],"version":plugin["version"],
        "builtin":plugin["builtin"],"sha256":plugin["sha256"],"enabled":enabled,
        "selectable":selectable,"missing_required_grants":missing,"missing_grants":plugin["missing_grants"]})
}

pub(super) async fn list(ctx: &Context<'_>) -> Outcome<Value> {
    let inventory = ctx.app.core.web_plugins().await;
    let generation = inventory["generation"].as_u64().ok_or_else(changed)?;
    let plugins = inventory["plugins"].as_array().ok_or_else(changed)?;
    let mut stores = vec![];
    for family in distribution::FAMILIES {
        let group_apps = if family.id == "managed" {
            &[Some("codex"), Some("agy")][..]
        } else {
            &[None][..]
        };
        for &app in group_apps {
            let active = match owner(ctx, family, app, generation).await {
                Ok(id) => plugins.iter().find(|p| p["id"] == id),
                Err(error) if error.code == "conflict" => return Err(changed()),
                Err(_) => None,
            };
            let choices = plugins
                .iter()
                .filter(|p| active.is_none_or(|a| a["id"] != p["id"]) && supports(p, family, app))
                .map(|p| describe(p, family))
                .collect::<Vec<_>>();
            stores.push(json!({"id":family.id,"app":app,
                "source":active.map(|p|describe(p,family)),
                "supported":active.is_some_and(|p|supports(p,family,app)),
                "choices":choices}));
        }
    }
    Ok(json!({"stores":stores}))
}
