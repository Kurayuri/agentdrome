//! The local device delegates an explicit set of actions to one pinned hub.
//! Pairing alone confers no management rights. All grants are deny-by-default.
use super::{
    contract::{Action, Actor, Scope},
    denied, invalid, modules, storage,
};
use crate::host::App;
use agentdrome_contracts::{Fault, Outcome, Role, now, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const KEY: &str = "management.delegation.v1";

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Delegation {
    pub revision: u64,
    pub destination: Option<String>,
    pub scopes: BTreeSet<String>,
}

impl Delegation {
    pub fn load(app: &App) -> Outcome<Self> {
        Ok(app
            .core
            .store()
            .get(KEY)
            .map_err(storage)?
            .unwrap_or_default())
    }

    pub fn replace(&self, destination: Option<String>, scopes: BTreeSet<String>) -> Outcome<Self> {
        validate(&scopes)?;
        if destination.is_none() && !scopes.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            revision: self.revision.checked_add(1).ok_or_else(denied)?,
            destination,
            scopes,
        })
    }

    fn additional_permissions(&self, action: &Action) -> bool {
        match action.permission {
            "collection.quota" => self.scopes.contains("collection.write"),
            "plugins.page_write" => self.scopes.contains("plugins.pages"),
            _ => true,
        }
    }

    pub fn permits(&self, action: &Action, scope: &Scope) -> bool {
        let granted = |action: &Action| {
            self.scopes
                .iter()
                .any(|item| matches_grant(item, action, Some(scope)))
        };
        if !self.additional_permissions(action) || !granted(action) {
            return false;
        }
        // Reconfirming a route with existing raw-body processors requires
        // both rights on the very same application, including on readback.
        action.id != super::providers::REAPPROVE
            || (matches!(scope.app.as_str(), "codex" | "agy")
                && scope.instance == "default"
                && ["providers.status", "plugins.content"]
                    .iter()
                    .all(|id| super::lookup(id).is_ok_and(|(_, required)| granted(required))))
    }
}

/// Use the same grammar for enrollment, discovery, execution and journal
/// access. An instance called "default" is not a wildcard. In particular,
/// changing a handler from instance to application scope invalidates any
/// old instance grants without making the saved delegation unreadable.
fn matches_grant(item: &str, action: &Action, target: Option<&Scope>) -> bool {
    let mut parts = item.split(':');
    if action.local_only || parts.next() != Some(action.permission) {
        return false;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => true,
        (Some(app), None, None) => {
            action.app_scoped
                && valid_id(app)
                && target.is_none_or(|s| s.app == app && s.instance == "default")
        }
        (Some(app), Some(instance), None) => {
            action.scoped
                && valid_id(app)
                && valid_id(instance)
                && target.is_none_or(|s| s.app == app && s.instance == instance)
        }
        _ => false,
    }
}

pub fn validate(scopes: &BTreeSet<String>) -> Outcome<()> {
    if scopes.len() > 128
        || scopes.iter().any(|item| {
            !modules()
                .iter()
                .flat_map(|m| m.actions())
                .any(|action| matches_grant(item, action, None))
        })
    {
        return Err(invalid());
    }
    Ok(())
}

pub fn permissions() -> BTreeSet<&'static str> {
    modules()
        .iter()
        .flat_map(|module| module.actions())
        .filter(|action| !action.local_only)
        .map(|action| action.permission)
        .collect()
}

pub fn current(app: &App, actor: &Actor) -> Outcome<Option<Delegation>> {
    if actor.local_to(app) {
        app.management
            .console()?
            .identity
            .check(&actor.admin(), false)?;
        return Ok(None);
    }
    let hub = app.network.hub_session().ok_or_else(denied)?;
    if app.core.node.role != Role::Node || hub.id != actor.owner.issuer {
        return Err(denied());
    }
    let delegation = Delegation::load(app)?;
    if delegation.destination.as_ref() != Some(&hub.destination) || delegation.scopes.is_empty() {
        return Err(denied());
    }
    Ok(Some(delegation))
}

pub fn visible(delegation: Option<&Delegation>, action: &Action) -> bool {
    delegation.is_none_or(|grant| {
        if action.id == super::providers::REAPPROVE {
            return ["codex", "agy"].iter().any(|app| {
                grant.permits(
                    action,
                    &Scope {
                        app: (*app).into(),
                        instance: "default".into(),
                    },
                )
            });
        }
        grant.additional_permissions(action)
            && grant
                .scopes
                .iter()
                .any(|item| matches_grant(item, action, None))
    })
}

pub fn authorize(
    app: &App,
    actor: &Actor,
    action: &Action,
    scope: &Scope,
    execute: bool,
) -> Outcome<u64> {
    let must_verify = execute && action.verified();
    match current(app, actor)? {
        None => {
            if must_verify {
                app.management
                    .console()?
                    .identity
                    .check(&actor.admin(), true)?;
            }
            Ok(actor.generation)
        }
        Some(grant) if grant.permits(action, scope) => {
            if must_verify && actor.verified_until <= now() {
                return Err(Fault::new(
                    "reauthentication_required",
                    "Verify the administrator again",
                ));
            }
            Ok(grant.revision)
        }
        _ => Err(denied()),
    }
}
