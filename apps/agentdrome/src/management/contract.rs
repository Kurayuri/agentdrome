//! The peer protocol carries assertions from an authenticated hub, never a
//! browser bearer token, a plugin invocation or a CLI command.
use super::{denied, invalid};
use crate::{host::App, identity::Admin};
use agentdrome_contracts::{Fault, Outcome, now, valid_id};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub const VERSION: u16 = 1;
pub const METHOD: &str = "management.v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub node: String,
    pub version: u16,
    pub command: Command,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Discover {},
    Query {
        action: String,
        input: Value,
    },
    Preview {
        action: String,
        input: Value,
    },
    Confirm {
        id: Uuid,
        ticket: String,
    },
    Upload {
        id: Uuid,
        offset: u64,
        data: String,
    },
    CatalogUpload {
        app: String,
        id: Uuid,
        offset: u64,
        data: String,
    },
    PricingUpload {
        id: Uuid,
        offset: u64,
        data: String,
    },
    Cancel {
        id: Uuid,
    },
    Get {
        id: Uuid,
    },
    List {},
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub issuer: String,
    pub operator: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub owner: Owner,
    pub session: String,
    pub generation: u64,
    pub verified_until: i64,
}

impl Actor {
    pub fn local(app: &App, admin: &Admin) -> Self {
        Self {
            owner: Owner {
                issuer: app.core.node.id.clone(),
                operator: admin.operator.clone(),
            },
            session: admin.session.clone(),
            generation: admin.generation,
            verified_until: admin.verified_until,
        }
    }
    pub fn admin(&self) -> Admin {
        Admin {
            operator: self.owner.operator.clone(),
            session: self.session.clone(),
            generation: self.generation,
            verified_until: self.verified_until,
        }
    }
    pub fn validate_peer(&self, peer: &str) -> Outcome<()> {
        if self.owner.issuer != peer
            || Uuid::parse_str(&self.owner.operator).is_err()
            || self.generation == 0
            || self.verified_until < 0
            || self.session.len() != 32
            || !self.session.bytes().all(|b| b.is_ascii_hexdigit())
            || self.verified_until > now() + 330
        {
            return Err(denied());
        }
        Ok(())
    }
    pub fn local_to(&self, app: &App) -> bool {
        self.owner.issuer == app.core.node.id
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    pub actor: Actor,
    pub request: Request,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Read,
    Change,
    SensitiveRead,
    Privileged,
}

#[derive(Serialize)]
pub struct Action {
    pub id: &'static str,
    pub title: &'static str,
    pub permission: &'static str,
    pub risk: Risk,
    pub local_only: bool,
    pub scoped: bool,
    pub app_scoped: bool,
    pub one_time: bool,
}

impl Action {
    pub const fn new(
        id: &'static str,
        title: &'static str,
        permission: &'static str,
        risk: Risk,
    ) -> Self {
        Self {
            id,
            title,
            permission,
            risk,
            local_only: false,
            scoped: false,
            app_scoped: false,
            one_time: false,
        }
    }
    pub const fn local(mut self) -> Self {
        self.local_only = true;
        self
    }
    pub const fn scoped(mut self) -> Self {
        self.scoped = true;
        self.app_scoped = false;
        self
    }
    /// A whole application, including all of its instances. An old
    /// permission:app:default grant must never expand into this scope.
    pub const fn application(mut self) -> Self {
        self.app_scoped = true;
        self.scoped = false;
        self
    }
    /// Repeated confirmation may return status, never reissue a secret.
    pub const fn one_time(mut self) -> Self {
        self.one_time = true;
        self
    }
    pub fn query(&self) -> bool {
        matches!(self.risk, Risk::Read | Risk::SensitiveRead)
    }
    pub fn verified(&self) -> bool {
        matches!(self.risk, Risk::SensitiveRead | Risk::Privileged)
    }
    pub fn description(&self, allowed: bool) -> Value {
        json!({"id":self.id,"title":self.title,"permission":self.permission,
            "risk":self.risk,"local_only":self.local_only,"scoped":self.scoped,"app_scoped":self.app_scoped,
            "version":VERSION,"minimum_host":"0.3.0","allowed":allowed,
            "cancel":if self.query() {"none"} else {"preview"}})
    }
}

/// When an action is scoped, only these top-level fields identify its target.
/// Handlers may never take an alternative target from a nested plugin payload.
#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub app: String,
    pub instance: String,
}

impl Scope {
    pub fn from_input(def: &Action, input: &Value) -> Outcome<Self> {
        if !input.is_object() {
            return Err(invalid());
        }
        if !def.scoped && !def.app_scoped {
            return Ok(Self::default());
        }
        let app = input["app"]
            .as_str()
            .filter(|a| valid_id(a))
            .ok_or_else(invalid)?;
        let instance = match input.get("instance") {
            Some(v) => v.as_str().filter(|i| valid_id(i)).ok_or_else(invalid)?,
            None => "default",
        };
        // Application-wide handlers use the default plugin entry point.
        // The grant is still for the entire application, never an instance.
        if def.app_scoped && instance != "default" {
            return Err(invalid());
        }
        Ok(Self {
            app: app.into(),
            instance: instance.into(),
        })
    }
}

/// Only review is displayed. Guard is opaque target state (e.g. an inner
/// preview handle or a revision) kept in memory until confirmation.
#[derive(Serialize)]
pub struct Plan {
    pub review: Value,
    pub guard: Value,
}

impl Plan {
    pub fn new(review: Value, guard: Value) -> Self {
        Self { review, guard }
    }
}

pub struct Context<'a> {
    pub app: &'a App,
    pub actor: &'a Actor,
    pub operation: Uuid,
    pub scope: &'a Scope,
    pub action: &'static Action,
    pub revision: u64,
    pub source: Option<&'a str>,
}

impl Context<'_> {
    /// Call after slow validation and before a side effect or sensitive read.
    pub fn check(&self) -> Outcome<()> {
        if self
            .app
            .network
            .session_id(&self.actor.owner.issuer)
            .as_deref()
            != self.source
        {
            return Err(denied());
        }
        if super::authority::authorize(self.app, self.actor, self.action, self.scope, true)?
            != self.revision
        {
            return Err(denied());
        }
        Ok(())
    }
}

/// Each handler owns its schemas and output projection. The router alone
/// accepts browser/peer requests and owns permissions and confirmations.
#[async_trait]
pub trait Module: Sync + Send {
    fn actions(&self) -> &'static [Action];

    async fn query(&self, _ctx: &Context<'_>, _input: Value) -> Outcome<Value> {
        Err(invalid())
    }
    async fn preview(&self, _ctx: &Context<'_>, _input: Value) -> Outcome<Plan> {
        Err(invalid())
    }
    async fn apply(&self, _ctx: &Context<'_>, _input: Value, _plan: Plan) -> Outcome<Value> {
        Err(invalid())
    }
}

pub fn changed() -> Fault {
    Fault::new("conflict", "Target changed. Review a new preview.")
}

pub fn decode<T: serde::de::DeserializeOwned>(input: Value) -> Outcome<T> {
    serde_json::from_value(input).map_err(|_| invalid())
}

pub fn empty(input: &Value) -> Outcome<()> {
    if input.as_object().is_some_and(|v| v.is_empty()) {
        Ok(())
    } else {
        Err(invalid())
    }
}
