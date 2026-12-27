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
        action.permission != "collection.quota" || self.scopes.contains("collection.write")
    }

    pub fn permits(&self, action: &Action, scope: &Scope) -> bool {
        !action.local_only
            && self.additional_permissions(action)
            && (self.scopes.contains(action.permission)
                || action.scoped
                    && self.scopes.contains(&format!(
                        "{}:{}:{}",
                        action.permission, scope.app, scope.instance
                    )))
    }
}

pub fn validate(scopes: &BTreeSet<String>) -> Outcome<()> {
    if scopes.len() > 128 {
        return Err(invalid());
    }
    for item in scopes {
        let parts = item.split(':').collect::<Vec<_>>();
        let valid = match parts.as_slice() {
            [name] => permissions().contains(name),
            [name, app, instance] => {
                valid_id(app)
                    && valid_id(instance)
                    && modules()
                        .iter()
                        .flat_map(|m| m.actions())
                        .any(|a| !a.local_only && a.permission == *name && a.scoped)
            }
            _ => false,
        };
        if !valid {
            return Err(invalid());
        }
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
        !action.local_only
            && grant.additional_permissions(action)
            && grant.scopes.iter().any(|scope| {
                scope == action.permission
                    || action.scoped
                        && scope
                            .split_once(':')
                            .is_some_and(|(name, _)| name == action.permission)
            })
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
