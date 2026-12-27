//! A schedule explicitly authorized on the device is independent of the
//! browser session. A delegated schedule additionally requires the original
//! grant, including its revision. A later grant must not revive a paid job.
//! Store this condition separately to preserve the v1 settings schema.
use super::{
    authority::{self, Delegation},
    contract::Context,
    denied, storage,
};
use agentdrome_contracts::Outcome;
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};

pub const COLLECTION: &str = "management.schedule.v1.collection";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub revision: u64,
    grant: Delegation,
}

impl Lease {
    pub fn issue(ctx: &Context<'_>, revision: u64) -> Outcome<Option<Self>> {
        ctx.check()?;
        let Some(grant) = authority::current(ctx.app, ctx.actor)? else {
            return Ok(None);
        };
        if grant.revision != ctx.revision || !grant.permits(ctx.action, ctx.scope) {
            return Err(denied());
        }
        Ok(Some(Self { revision, grant }))
    }

    /// A subsequent local or CLI edit has its own higher revision. An old
    /// lease never controls that new plan, even if the settings are identical.
    pub fn valid(store: &Store, key: &str, revision: u64) -> Outcome<bool> {
        let Some(lease) = store.get::<Option<Self>>(key).map_err(storage)?.flatten() else {
            return Ok(true);
        };
        if lease.revision != revision {
            return Ok(true);
        }
        let current: Option<Delegation> = store.get(authority::KEY).map_err(storage)?;
        Ok(lease.grant.destination.is_some()
            && !lease.grant.scopes.is_empty()
            && current.as_ref() == Some(&lease.grant))
    }
}
