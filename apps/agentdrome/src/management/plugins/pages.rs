//! A browser can echo the issued target and submit fields, but can never
//! select an executable, file, operation phase or delegated identity.
use super::{Context, Plan, changed, decode, empty, invalid};
use agentdrome_contracts::Outcome;
use agentdrome_core::package::{PackagePageAccess, PackagePageTarget};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use uuid::Uuid;

// A page epoch is a public invalidation key, not a credential. The transport
// authenticates the current actor and checks the grant on every operation.
fn epoch(ctx: &Context<'_>) -> String {
    static BOOT: OnceLock<Uuid> = OnceLock::new();
    let scope = json!([
        BOOT.get_or_init(Uuid::new_v4),
        ctx.app.core.node.id,
        ctx.actor.owner,
        ctx.actor.session,
        ctx.actor.generation,
        ctx.source,
        ctx.revision,
    ]);
    format!("{:x}", Sha256::digest(scope.to_string()))
}

fn take(input: &mut Value, field: &str) -> Outcome<Value> {
    input
        .as_object_mut()
        .and_then(|map| map.remove(field))
        .ok_or_else(invalid)
}

fn target(ctx: &Context<'_>, mut input: Value) -> Outcome<PackagePageTarget> {
    if take(&mut input, "epoch")? != epoch(ctx) {
        return Err(changed());
    }
    decode(input)
}

pub(super) async fn query(ctx: &Context<'_>, mut input: Value) -> Outcome<Value> {
    ctx.check()?;
    let core = &ctx.app.core;
    let action = super::ACTIONS
        .iter()
        .find(|action| action.id == "plugins.page_write")
        .ok_or_else(invalid)?;
    let access = if super::super::authority::authorize(ctx.app, ctx.actor, action, ctx.scope, false)
        .is_ok_and(|revision| revision == ctx.revision)
    {
        PackagePageAccess::ReadWrite
    } else {
        PackagePageAccess::Read
    };
    let mut result = match ctx.action.id {
        "plugins.pages" => {
            empty(&input)?;
            core.package_pages(access).await?
        }
        "plugins.page" => core.package_page(&target(ctx, input)?, access).await?,
        "plugins.page_read" => {
            let id: String = decode(take(&mut input, "query")?)?;
            let fields = take(&mut input, "input")?;
            let page = target(ctx, input)?;
            return core
                .package_page_read(&page, &id, fields, access, || ctx.check())
                .await;
        }
        _ => return Err(invalid()),
    };
    result["node"] = json!(core.node.id);
    result["epoch"] = json!(epoch(ctx));
    Ok(result)
}

pub(super) async fn preview(ctx: &Context<'_>, mut input: Value) -> Outcome<Plan> {
    let fields = take(&mut input, "input")?;
    let page = target(ctx, input)?;
    let guard = ctx.app.core.package_page_preview(&page, fields).await?;
    let mut review = guard.clone();
    review["warning"] = json!(
        "此报告由插件提供。请核对目标和变更内容。确认后可能产生外部写入或费用，结果不明时请先回读。"
    );
    Ok(Plan::new(review, guard))
}

pub(super) async fn apply(ctx: &Context<'_>, mut input: Value, plan: Plan) -> Outcome<Value> {
    let fields = take(&mut input, "input")?;
    let page = target(ctx, input)?;
    ctx.app
        .core
        .package_page_apply(&page, fields, &plan.guard, || ctx.check())
        .await?;
    Ok(json!({"plugin":page.plugin,"capability":page.capability,
              "app":page.app,"instance":page.instance,"status":"applied"}))
}
