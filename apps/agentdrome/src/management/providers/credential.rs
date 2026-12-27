//! The vault receives a key through the existing accounts plugin only. Store
//! the approved destination separately so a delegated catalog editor cannot
//! point a target's pre-existing credential at an arbitrary new upstream.
use super::{
    Context, Guard, Invoke, Outcome, Value, Write, changed, decode, denied, fields, invalid, json,
    query, rows, storage, unconfirmed,
};
use crate::management::contract::Owner;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    id: Option<Uuid>,
    revision: Option<u64>,
    name: String,
    api_key: String,
    protocol: String,
    base_url: String,
}

#[derive(Serialize, Deserialize)]
struct Destination {
    owner: Owner,
    app: String,
    revision: u64,
    protocol: String,
    base_url: String,
}

fn key(id: Uuid) -> String {
    format!("management.providers.destination.v1.{id}")
}

fn destination(ctx: &Context<'_>, id: Uuid) -> Outcome<Option<Destination>> {
    ctx.app.core.store().get(&key(id)).map_err(storage)
}

pub(in crate::management) fn address(app: &str, protocol: &str, base: &str) -> Outcome<String> {
    let url = reqwest::Url::parse(base).map_err(|_| invalid())?;
    if !matches!(
        (app, protocol),
        ("codex", "responses" | "chat" | "anthropic") | ("agy", "gemini")
    ) || base.len() > 2048
        || base.chars().any(char::is_control)
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub(super) fn local(account: &Value, app: &str) -> bool {
    account["app"] == app && account["kind"] == "api_key" && account["custody"] == "local"
}

fn approved(ctx: &Context<'_>, account: &Value) -> Outcome<Option<(Uuid, Destination)>> {
    let Some(app) = account["app"].as_str() else {
        return Ok(None);
    };
    if !local(account, app) || (!ctx.scope.app.is_empty() && ctx.scope.app != app) {
        return Ok(None);
    }
    let id = decode(account["id"].clone())?;
    Ok(destination(ctx, id)?
        .filter(|pin| {
            pin.app == app
                && account["revision"] == pin.revision
                && (ctx.actor.local_to(ctx.app) || pin.owner == ctx.actor.owner)
        })
        .map(|pin| (id, pin)))
}

/// A handoff can restore a secret-free placeholder. Expose its pre-existing
/// destination only on the same target, at the matching account revision.
pub(in crate::management) fn handoff_destination(
    ctx: &Context<'_>,
    account: &Value,
) -> Outcome<Option<Value>> {
    Ok(approved(ctx, account)?
        .map(|(_, pin)| json!({"protocol":pin.protocol, "base_url":pin.base_url})))
}

/// Call only once the replacement account has been verified at revision + 1.
/// The old owner cannot inherit a key supplied by the target administrator.
pub(in crate::management) fn handoff_reauthorized(
    ctx: &Context<'_>,
    before: &Value,
) -> Outcome<()> {
    let (id, mut pin) = approved(ctx, before)?.ok_or_else(denied)?;
    if ctx.actor.local_to(ctx.app) || pin.owner != ctx.actor.owner {
        return Err(denied());
    }
    pin.revision = pin.revision.checked_add(1).ok_or_else(invalid)?;
    ctx.app.core.store().set(&key(id), &pin).map_err(storage)
}

/// A metadata-only update must never move an existing credential to a new
/// destination or transfer ownership. A missing/stale pin stays unapproved.
pub(in crate::management) fn retain_destination(
    ctx: &Context<'_>,
    before: &Value,
    after: &Value,
) -> Outcome<()> {
    if ctx.action.id != "accounts.edit"
        || before["id"] != after["id"]
        || !local(before, &ctx.scope.app)
        || !local(after, &ctx.scope.app)
        || before["status"] != after["status"]
    {
        return Err(changed());
    }
    let Some((id, mut pin)) = approved(ctx, before)? else {
        return if ctx.actor.local_to(ctx.app) {
            Ok(())
        } else {
            Err(denied())
        };
    };
    pin.revision = pin.revision.checked_add(1).ok_or_else(changed)?;
    if after["revision"] != pin.revision {
        return Err(changed());
    }
    ctx.check()?;
    ctx.app.core.store().set(&key(id), &pin).map_err(storage)
}

pub(super) fn display(ctx: &Context<'_>, account: &Value) -> Outcome<Value> {
    let mut row = fields(account, &["id", "name", "revision", "status"]);
    if let Some(pin) = super::handoff_destination(ctx, account)? {
        row["protocol"] = pin["protocol"].clone();
        row["base_url"] = pin["base_url"].clone();
    }
    row["editable"] = json!(ctx.actor.local_to(ctx.app) || row["base_url"].is_string());
    Ok(row)
}

pub(super) fn permits(ctx: &Context<'_>, provider: &Value, revision: &Value) -> Outcome<()> {
    if ctx.actor.local_to(ctx.app) {
        return Ok(());
    }
    let id = decode(provider["account_id"].clone())?;
    if destination(ctx, id)?.is_some_and(|pin| {
        pin.owner == ctx.actor.owner
            && pin.app == ctx.scope.app
            && *revision == pin.revision
            && provider["protocol"] == pin.protocol
            && provider["base_url"] == pin.base_url
    }) {
        return Ok(());
    }
    Err(denied())
}

fn request(ctx: &Context<'_>, input: Value) -> Outcome<(Write, Destination)> {
    ctx.check()?;
    let Credential {
        id,
        revision,
        name,
        api_key,
        protocol,
        base_url,
    } = decode(input)?;
    let app = &ctx.scope.app;
    let base_url = address(app, &protocol, &base_url)?;
    if api_key.is_empty()
        || api_key.len() > 8192
        || !api_key.bytes().all(|b| b.is_ascii_graphic())
        || name.trim().is_empty()
        || name.chars().any(char::is_control)
        || name.contains(&api_key)
        || base_url.contains(&api_key)
    {
        return Err(invalid());
    }
    let mut args =
        json!({"name":name,"api_key":api_key,"app":app,"kind":"api_key","custody":"local"});
    let next = match (id, revision) {
        (None, None) => 1,
        (Some(id), Some(revision)) if revision > 0 => {
            if !ctx.actor.local_to(ctx.app)
                && !destination(ctx, id)?.is_some_and(|pin| {
                    pin.owner == ctx.actor.owner
                        && pin.app == *app
                        && pin.revision == revision
                        && pin.protocol == protocol
                        && pin.base_url == base_url
                })
            {
                return Err(denied());
            }
            args["id"] = json!(id);
            args["if_revision"] = json!(revision);
            revision.checked_add(1).ok_or_else(invalid)?
        }
        _ => return Err(invalid()),
    };
    let pin = Destination {
        owner: ctx.actor.owner.clone(),
        app: app.clone(),
        revision: next,
        protocol,
        base_url,
    };
    Ok((Write::new(ctx, "accounts", "account.save", args), pin))
}

// A key rotation changes all suppliers referencing the account. A delegated
// user cannot approve another origin indirectly through a previous binding.
pub(in crate::management) async fn handoff_references(
    ctx: &Context<'_>,
    before: &Value,
    generation: u64,
) -> Outcome<Vec<Value>> {
    if before.is_null() {
        return Ok(Vec::new());
    }
    let app = before["app"].as_str().ok_or_else(invalid)?;
    if !local(before, app) {
        return Err(denied());
    }
    let pin = if ctx.actor.local_to(ctx.app) {
        None
    } else {
        Some(approved(ctx, before)?.ok_or_else(denied)?.1)
    };
    let req = Invoke::new("provider.list", json!({})).app(app);
    let data = ctx
        .app
        .core
        .builtin_query(&req, "providers", generation)
        .await?;
    let mut related = Vec::new();
    for row in rows(&data, "providers")? {
        if row["account_id"] != before["id"] {
            continue;
        }
        if pin.as_ref().is_some_and(|p| {
            row["app"] != p.app || row["protocol"] != p.protocol || row["base_url"] != p.base_url
        }) {
            return Err(denied());
        }
        related.push(fields(
            row,
            &["id", "revision", "name", "protocol", "base_url"],
        ));
    }
    Ok(related)
}

pub(super) async fn preview(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
) -> Outcome<(Value, Value)> {
    let (write, pin) = request(ctx, input)?;
    let report = write.preview(ctx, generation).await?;
    if !local(&report, &pin.app) || report["replace_secret"] != true {
        return Err(changed());
    }
    let before = &report["previous"];
    let related = super::handoff_references(ctx, before, generation).await?;
    let review = json!({
        "before":if before.is_null() {Value::Null} else {fields(before, &["id","name","revision"])},
        "after":{"name":report["name"],"app":pin.app,"revision":pin.revision,
            "protocol":pin.protocol,"endpoint":pin.base_url},
        "providers":related,
        "impact":"仅目标节点的本机 API 账号库保存密钥。更新后旧账号授权失效，此操作不访问上游。",
        "recovery":"重新输入正确的密钥并核对路由。页面无法取回原密钥。"
    });
    Ok((review, json!({"account":report,"providers":related})))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, mut guard: Guard) -> Outcome<Value> {
    let (write, pin) = request(ctx, input)?;
    let before = &guard.preview["account"]["previous"];
    if super::handoff_references(ctx, before, guard.generation).await?
        != rows(&guard.preview, "providers")?
    {
        return Err(changed());
    }
    guard.preview = guard.preview["account"].take();
    let saved = write.apply(ctx, &guard).await?;
    let id: Uuid = decode(saved["id"].clone()).map_err(|_| unconfirmed())?;
    if !local(&saved, &pin.app)
        || saved["status"] != "ready"
        || saved["revision"] != pin.revision
        || saved["name"] != guard.preview["name"]
        || query(
            ctx,
            "accounts",
            "account.get",
            json!({"id":id}),
            guard.generation,
        )
        .await
        .map_err(|_| unconfirmed())?
            != saved
    {
        return Err(unconfirmed());
    }
    if !ctx.actor.local_to(ctx.app) && !guard.preview["previous"].is_null() {
        super::handoff_reauthorized(ctx, &guard.preview["previous"]).map_err(|_| unconfirmed())?;
    } else {
        ctx.app
            .core
            .store()
            .set(&key(id), &pin)
            .map_err(|_| unconfirmed())?;
    }
    display(ctx, &saved).map_err(|_| unconfirmed())
}
