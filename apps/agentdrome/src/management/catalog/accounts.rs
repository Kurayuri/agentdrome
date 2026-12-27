//! Edit public labels only. Changing a key or choosing a login still goes
//! through the destination-bound provider and official login flows.
use super::*;
use std::collections::BTreeSet;

pub(super) fn actions() -> Vec<Action> {
    vec![
        action("accounts.list", "读取账号目录", "accounts.read", Risk::Read),
        action(
            "accounts.check",
            "批量检查账号状态",
            "accounts.check",
            Risk::SensitiveRead,
        ),
        action(
            "accounts.suggest",
            "查询本地账号建议",
            "accounts.check",
            Risk::SensitiveRead,
        ),
        action(
            "accounts.edit",
            "修改账号公开资料",
            "accounts.edit",
            Risk::Privileged,
        ),
        action(
            "accounts.remove",
            "移除账号登记",
            "accounts.remove",
            Risk::Privileged,
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    ids: Vec<Uuid>,
    min_remaining: Option<u8>,
    max_age_seconds: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: Uuid,
    revision: u64,
    name: String,
    group: String,
    tags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: Uuid,
    revision: u64,
}

fn public(row: &Value) -> Value {
    fields(
        row,
        &[
            "id", "name", "app", "kind", "custody", "revision", "status", "group", "tags",
        ],
    )
}

pub(super) async fn get(ctx: &Context<'_>, id: Uuid, generation: u64) -> Outcome<Value> {
    let item = read(ctx, "accounts", "account.get", json!({"id":id}), generation).await?;
    if item["id"] != json!(id) || item["app"] != ctx.scope.app || !item["revision"].is_u64() {
        return Err(changed());
    }
    Ok(item)
}

async fn inspect(ctx: &Context<'_>, selected: Selection, generation: u64) -> Outcome<Value> {
    let Selection {
        ids,
        min_remaining,
        max_age_seconds,
    } = selected;
    let check = ctx.action.id == "accounts.check";
    if ids.is_empty()
        || ids.len() > if check { 32 } else { 128 }
        || ids.iter().any(Uuid::is_nil)
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
        || min_remaining.is_some_and(|v| v > 100)
        || max_age_seconds.is_some_and(|age| !(60..=86400).contains(&age))
        || check && (min_remaining.is_some() || max_age_seconds.is_some())
    {
        return Err(invalid());
    }
    let directory = read(ctx, "accounts", "account.list", json!({}), generation).await?;
    let all = rows(&directory, "accounts")?;
    if !ids.iter().all(|id| {
        all.iter().any(|row| {
            row["app"] == ctx.scope.app
                && row["id"] == json!(id)
                && row["custody"] == "local"
                && (check || row["kind"] == "native")
        })
    }) {
        return Err(denied());
    }
    let mut input = json!({"ids":ids});
    if check {
        let adapter = agentdrome_native_spec::lookup(&ctx.scope.app).ok_or_else(invalid)?;
        let result = read(ctx, adapter.owner, "account.check", input, generation).await?;
        let values = rows(&result, "results")?;
        if result["network"] != false
            || result["inference"] != false
            || result["app"] != ctx.scope.app
            || values.len() != ids.len()
            || !values
                .iter()
                .zip(ids)
                .all(|(row, id)| row["account_id"] == json!(id))
        {
            return Err(changed());
        }
        return Ok(
            json!({"results":values.iter().map(|row|fields(row,&["account_id","verified","status"])).collect::<Vec<_>>(),
            "network":false,"automatic":false}),
        );
    }
    if let Some(min) = min_remaining {
        input["min_remaining"] = json!(min);
    }
    if let Some(age) = max_age_seconds {
        input["max_age_seconds"] = json!(age);
    }
    let req = Invoke::new("account.suggest", input.clone()).app(&ctx.scope.app);
    let (plugin, builtin) = ctx
        .app
        .core
        .managed_resolution(&req, generation, Effect::Read)
        .await?;
    if !builtin
        || !matches!(
            plugin.as_str(),
            "account-manual" | "account-health" | "account-threshold"
        )
    {
        return Err(unavailable());
    }
    let result = read(ctx, &plugin, "account.suggest", input, generation).await?;
    if result["network"] != false
        || result["automatic"] != false
        || result["changes_default_login"] != false
        || result["changes_managed_cli"] != false
        || result["app"] != ctx.scope.app
        || result["scope"] != "advice"
    {
        return Err(changed());
    }
    let candidates = rows(&result, "candidates")?;
    let has_id = |id: &Value| ids.iter().any(|i| json!(i) == *id);
    if candidates.iter().any(|c| !has_id(&c["account_id"]))
        || !result["recommended_account_id"].is_null() && !has_id(&result["recommended_account_id"])
    {
        return Err(changed());
    }
    Ok(
        json!({"policy":result["policy"],"recommended_account_id":result["recommended_account_id"],
        "network":false,"automatic":false,"candidates":candidates.iter().map(|row|
        fields(row,&["account_id","eligible","verified","status","remaining_percent","last_success_at"])).collect::<Vec<_>>()}),
    )
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    match ctx.action.id {
        "accounts.list" => {
            empty(&input)?;
            let result = read(ctx, "accounts", "account.list", json!({}), generation).await?;
            let accounts = rows(&result, "accounts")?
                .iter()
                .filter(|a| a["custody"] == "local" && a["app"] == ctx.scope.app)
                .map(|a| {
                    let mut row = public(a);
                    let editable = a["kind"] == "native"
                        || ctx.actor.local_to(ctx.app)
                        || providers::handoff_destination(ctx, a)?.is_some();
                    row["editable"] = json!(editable);
                    Ok(row)
                })
                .collect::<Outcome<Vec<_>>>()?;
            Ok(json!({"accounts":accounts}))
        }
        "accounts.check" | "accounts.suggest" => inspect(ctx, decode(input)?, generation).await,
        _ => Err(invalid()),
    }
}

async fn request(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
) -> Outcome<(Write<'static>, Value)> {
    let (target, edit) = match ctx.action.id {
        "accounts.edit" => {
            let item: Edit = decode(input)?;
            if item.name.trim().is_empty() || item.name.len() > 256 || item.tags.len() > 32 {
                return Err(invalid());
            }
            (
                Target {
                    id: item.id,
                    revision: item.revision,
                },
                Some(item),
            )
        }
        "accounts.remove" => (decode(input)?, None),
        _ => return Err(invalid()),
    };
    let before = get(ctx, target.id, generation).await?;
    if before["custody"] != "local"
        || !ctx.actor.local_to(ctx.app)
            && before["kind"] != "native"
            && providers::handoff_destination(ctx, &before)?.is_none()
    {
        return Err(denied());
    }
    if before["revision"] != target.revision || instances::references_account(ctx, target.id)? {
        return Err(changed());
    }
    let (op, args) = if let Some(edit) = edit {
        (
            "account.save",
            json!({"id":target.id,"if_revision":target.revision,
            "name":edit.name,"group":edit.group,"tags":edit.tags,
            "app":ctx.scope.app,"kind":before["kind"],"custody":"local"}),
        )
    } else {
        ("account.remove", json!({"id":target.id}))
    };
    Ok((Write::new(ctx, "accounts", op, args, generation), before))
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let (change, before) = request(ctx, input, generation).await?;
    let draft = change.preview(ctx).await?;
    let edit = ctx.action.id == "accounts.edit";
    if edit && (draft["replace_secret"] != false || draft["previous"] != before)
        || !edit && draft["remove"] != before
    {
        return Err(changed());
    }
    Ok(Plan::new(
        json!({"before":public(&before),"after":if edit{public(&draft)}else{Value::Null},
        "impact":if edit{"公开资料修订后，原生账号须重新核实。密钥和目的地保持不变。"}
            else{"永久移除账号登记和关联密钥。原生客户端目录保留，历史导入无法复用已移除的 ID。"}}),
        draft,
    ))
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    let (change, before) = request(ctx, input, generation).await?;
    let id: Uuid = decode(before["id"].clone())?;
    let saved = change.apply(ctx, &plan.guard).await?;
    if ctx.action.id == "accounts.remove" {
        let result = read(ctx, "accounts", "account.list", json!({}), generation)
            .await
            .map_err(|_| uncertain())?;
        if saved["removed"] != json!(id)
            || !rows(&result, "retired")
                .map_err(|_| uncertain())?
                .contains(&json!(id))
        {
            return Err(uncertain());
        }
        return Ok(json!({"removed":id}));
    }
    let checked = get(ctx, id, generation).await.map_err(|_| uncertain())?;
    if checked != saved
        || checked["revision"].as_u64()
            != before["revision"].as_u64().and_then(|r| r.checked_add(1))
    {
        return Err(uncertain());
    }
    if checked["kind"] == "api_key" {
        providers::retain_destination(ctx, &before, &checked).map_err(|_| uncertain())?;
    }
    Ok(public(&checked))
}
