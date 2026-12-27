//! Only an approved slot accepts bytes. Keep the selector, scope and payload
//! destination inseparable so that a data file can never authorize discovery.
use super::{Actor, App, Context, Scope, authority, catalog, invalid, lookup, plugins, pricing};
use agentdrome_contracts::Outcome;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) enum Channel {
    Plugin,
    Catalog(String),
    Pricing,
}

impl Channel {
    pub(super) fn receive(
        self,
        app: &App,
        actor: &Actor,
        source: Option<&str>,
        id: Uuid,
        offset: u64,
        data: String,
    ) -> Outcome<Value> {
        let (name, input) = match &self {
            Self::Plugin => ("plugins.upload", json!({})),
            Self::Pricing => ("pricing.upload", json!({})),
            Self::Catalog(app) if matches!(app.as_str(), "codex" | "agy") => {
                ("catalog.upload", json!({"app": app}))
            }
            Self::Catalog(_) => return Err(invalid()),
        };
        let (_, action) = lookup(name)?;
        let scope = Scope::from_input(action, &input)?;
        let revision = authority::authorize(app, actor, action, &scope, true)?;
        let ctx = Context {
            app,
            actor,
            source,
            operation: id,
            scope: &scope,
            action,
            revision,
        };
        let receipt = match self {
            Self::Plugin => plugins::upload_chunk(&ctx, id, offset, data),
            Self::Pricing => pricing::upload_chunk(&ctx, id, offset, data),
            Self::Catalog(_) => catalog::upload_chunk(&ctx, id, offset, data),
        }?;
        ctx.check()?;
        Ok(receipt)
    }
}
