//! W08 and W11 each authorize a distinct target operation. Their only launch
//! extension points are a short-lived route or a verified restored branch.
use super::{
    APP, Catalog, Context, Outcome, Plan, Route, START, Target, authority, changed, denied,
    execute, plan, resume::Fork, scope,
};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
pub(super) enum Purpose {
    Ordinary,
    Proxy,
    Resume,
}

pub(super) enum Extension<'a> {
    None,
    Proxy(Box<dyn Route>),
    Resume(Fork<'a>),
}

pub(super) async fn preflight(ctx: &Context<'_>, id: Uuid, purpose: Purpose) -> Outcome<Plan> {
    scope(ctx, APP, Some(id))?;
    if authority::authorize(ctx.app, ctx.actor, &START, ctx.scope, false)? != ctx.revision {
        return Err(denied());
    }
    let table = Catalog::load(ctx)?;
    let row = table.owned(&ctx.actor.owner, id)?;
    let run = ctx.app.management.instances.status(id)?.map(|r| r.id);
    plan(
        ctx,
        row,
        &Target {
            app: APP.into(),
            instance: id,
            run,
        },
        purpose,
    )
    .await
}

pub(in crate::management) async fn proxy_preview(ctx: &Context<'_>, id: Uuid) -> Outcome<Plan> {
    preflight(ctx, id, Purpose::Proxy).await
}

pub(in crate::management) async fn proxy_start(
    ctx: &Context<'_>,
    id: Uuid,
    guard: Value,
    profile: Box<dyn Route>,
) -> Outcome<Value> {
    if proxy_preview(ctx, id).await?.guard != guard {
        return Err(changed());
    }
    let table = Catalog::load(ctx)?;
    let row = table.owned(&ctx.actor.owner, id)?;
    execute(ctx, row, guard, Extension::Proxy(profile), None).await
}
