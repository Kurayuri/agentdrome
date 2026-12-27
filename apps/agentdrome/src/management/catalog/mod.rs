//! Typed administration of the existing v1 catalogs. None of these actions
//! receives an implementation, protocol method, executable or file name.
mod accounts;
mod assignments;
mod demo;
mod exchange;
mod imports;
mod native;
mod projects;
mod target;

pub(super) use imports::materialize;

use super::{contract::*, denied, instances, invalid, plugins, providers, storage, unavailable};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome, Role};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;
use target::{Write, fields, read, rows, uncertain};
use uuid::Uuid;

pub struct Catalog;

const fn action(
    id: &'static str,
    title: &'static str,
    permission: &'static str,
    risk: Risk,
) -> Action {
    Action::new(id, title, permission, risk).application()
}

static ACTIONS: LazyLock<Vec<Action>> = LazyLock::new(|| {
    [
        accounts::actions(),
        assignments::actions(),
        demo::actions(),
        exchange::actions(),
        imports::actions(),
        native::actions(),
        projects::actions(),
    ]
    .into_iter()
    .flatten()
    .collect()
});

fn scope(ctx: &Context<'_>, mut input: Value) -> Outcome<Value> {
    let native = ctx.action.id.starts_with("native.");
    let application = if ctx.action.id.starts_with("demo.") {
        ctx.scope.app == demo::APP
    } else {
        matches!(ctx.scope.app.as_str(), "codex" | "agy")
    };
    if !application
        || !(ctx.scope.instance == "default" || native && ctx.scope.instance == "desktop")
    {
        return Err(invalid());
    }
    let fields = input.as_object_mut().ok_or_else(invalid)?;
    if fields.remove("app") != Some(json!(ctx.scope.app))
        || fields
            .remove("instance")
            .is_some_and(|id| id != ctx.scope.instance)
    {
        return Err(invalid());
    }
    if ctx.action.local_only
        && (!ctx.actor.local_to(ctx.app) || ctx.app.core.node.role != Role::Hub)
    {
        return Err(denied());
    }
    Ok(input)
}

pub(super) fn upload_chunk(
    ctx: &Context<'_>,
    id: Uuid,
    offset: u64,
    data: String,
) -> Outcome<Value> {
    if ctx.action.id != "catalog.upload"
        || !matches!(ctx.scope.app.as_str(), "codex" | "agy")
        || ctx.scope.instance != "default"
    {
        return Err(invalid());
    }
    ctx.app
        .management
        .catalog_uploads
        .write_chunk(ctx, id, offset, data)
}

#[async_trait]
impl Module for Catalog {
    fn actions(&self) -> &'static [Action] {
        &ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        let input = scope(ctx, input)?;
        ctx.check()?;
        let generation = ctx.app.core.generation().await;
        match ctx.action.id.split('.').next() {
            Some("accounts") => accounts::query(ctx, input, generation).await,
            Some("assignments") => assignments::query(ctx, input, generation).await,
            Some("demo") => demo::query(ctx, input, generation).await,
            Some("exchange") => exchange::query(ctx, input, generation).await,
            Some("projects") => projects::query(ctx, input, generation).await,
            Some("native") => native::query(ctx, input, generation).await,
            Some("catalog") => imports::query(ctx, input),
            _ => Err(invalid()),
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        let input = scope(ctx, input)?;
        ctx.check()?;
        let generation = ctx.app.core.generation().await;
        match ctx.action.id.split('.').next() {
            Some("accounts") => accounts::preview(ctx, input, generation).await,
            Some("assignments") => assignments::preview(ctx, input, generation).await,
            Some("demo") => demo::preview(ctx, input, generation).await,
            Some("exchange") => exchange::preview(ctx, input, generation).await,
            Some("projects") => projects::preview(ctx, input, generation).await,
            Some("native") => native::preview(ctx, input, generation).await,
            Some("catalog") => imports::preview(ctx, input, generation).await,
            _ => Err(invalid()),
        }
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let input = scope(ctx, input)?;
        ctx.check()?;
        let generation = ctx.app.core.generation().await;
        match ctx.action.id.split('.').next() {
            Some("accounts") => accounts::apply(ctx, input, generation, plan).await,
            Some("assignments") => assignments::apply(ctx, input, generation, plan).await,
            Some("demo") => demo::apply(ctx, input, generation, plan).await,
            Some("exchange") => exchange::apply(ctx, input, generation, plan).await,
            Some("projects") => projects::apply(ctx, input, generation, plan).await,
            Some("native") => native::apply(ctx, input, generation, plan).await,
            Some("catalog") => imports::apply(ctx, input, generation, plan).await,
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::authority::Delegation;
    use std::collections::BTreeSet;

    #[test]
    fn default_instance_never_becomes_an_application_grant() {
        let scope = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        let other = Scope {
            app: "agy".into(),
            ..scope.clone()
        };
        let desktop = Scope {
            instance: "desktop".into(),
            ..scope.clone()
        };
        let grant = |value: String| Delegation {
            scopes: BTreeSet::from([value]),
            ..Default::default()
        };
        for route in ACTIONS.iter().filter(|a| !a.local_only) {
            let old = grant(format!("{}:codex:default", route.permission));
            let app = grant(format!("{}:codex", route.permission));
            let process = matches!(route.permission, "native.read" | "native.control");
            assert_eq!(route.scoped, process, "{}", route.id);
            assert_eq!(route.app_scoped, !process, "{}", route.id);
            assert_eq!(old.permits(route, &scope), process, "{}", route.id);
            assert_eq!(app.permits(route, &scope), !process, "{}", route.id);
            for refused in [&desktop, &other] {
                assert!(!old.permits(route, refused));
                assert!(!app.permits(route, refused));
            }
        }
    }
}
