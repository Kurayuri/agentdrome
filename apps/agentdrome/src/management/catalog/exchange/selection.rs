//! A rollback restores a destination, so it needs the same approval as a
//! fresh activation. Adapter backups and their private diffs stay on target.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    id: Uuid,
}

fn owner(ctx: &Context<'_>) -> Outcome<&'static str> {
    agentdrome_native_spec::lookup(&ctx.scope.app)
        .map(|a| a.owner)
        .ok_or_else(invalid)
}

fn key(ctx: &Context<'_>, id: Uuid) -> String {
    format!("management.providers.backup.v1.{}.{id}", ctx.scope.app)
}

fn owned(ctx: &Context<'_>, id: Uuid) -> Outcome<bool> {
    if ctx.actor.local_to(ctx.app) {
        return Ok(true);
    }
    let issued: Option<Owner> = ctx.app.core.store().get(&key(ctx, id)).map_err(storage)?;
    Ok(issued.as_ref() == Some(&ctx.actor.owner))
}

async fn selection(ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
    let data = read(
        ctx,
        owner(ctx)?,
        "provider.selection",
        json!({}),
        generation,
    )
    .await?;
    if data["app"] != ctx.scope.app {
        return Err(changed());
    }
    Ok(data)
}

pub(super) async fn current(ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
    Ok(selection(ctx, generation).await?["active"].clone())
}

pub(super) async fn history(ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
    let data = selection(ctx, generation).await?;
    let directory = read(ctx, "providers", "provider.list", json!({}), generation).await?;
    let native: Vec<_> = rows(&directory, "providers")?
        .iter()
        .filter(|p| local(p, &ctx.scope.app) && p["protocol"] == "native")
        .map(public)
        .collect();
    let mut backups = Vec::new();
    for row in rows(&data, "backups")? {
        if owned(ctx, decode(row["id"].clone())?)? {
            backups.push(fields(
                row,
                &["id", "scope", "at", "selection", "selection_matches"],
            ));
        }
    }
    Ok(json!({"active":data["active"],"backups":backups,"native":native}))
}

async fn destination(ctx: &Context<'_>, target: Target, generation: u64) -> Outcome<Value> {
    let row = provider(ctx, &target, generation).await?;
    if !matches!(
        (ctx.scope.app.as_str(), row["protocol"].as_str()),
        ("codex", Some("native" | "responses")) | ("agy", Some("gemini"))
    ) {
        return Err(invalid());
    }
    let revision = authorized(ctx, &row, generation).await?;
    Ok(json!({"provider":row,"account_revision":revision}))
}

pub(super) async fn prepare(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Command> {
    let (method, args, expected) = match ctx.action.id {
        "exchange.activate" => {
            let selected = destination(ctx, decode(input)?, generation).await?;
            (
                "provider.activate",
                json!({"provider_id":selected["provider"]["id"]}),
                selected,
            )
        }
        "exchange.deactivate" => {
            empty(&input)?;
            let active = current(ctx, generation).await?;
            if active.is_null() {
                return Err(changed());
            }
            ("provider.deactivate", json!({}), json!({"before":active}))
        }
        "exchange.rollback" => {
            let Backup { id } = decode(input)?;
            if !owned(ctx, id)? {
                return Err(denied());
            }
            let data = selection(ctx, generation).await?;
            let backup = rows(&data, "backups")?
                .iter()
                .find(|row| row["id"] == json!(id) && row["selection_matches"] == true)
                .ok_or_else(changed)?;
            let previous = &backup["selection"]["before"];
            let mut expected =
                json!({"id":id,"before":data["active"],"after":previous,"scope":backup["scope"]});
            if !previous.is_null() {
                let target = Target {
                    id: decode(previous["provider_id"].clone())?,
                    revision: decode(previous["revision"].clone())?,
                };
                expected["restored"] = destination(ctx, target, generation).await?;
            }
            ("provider.rollback", json!({"id":id}), expected)
        }
        _ => return Err(invalid()),
    };
    Ok(Command {
        write: Write::new(ctx, owner(ctx)?, method, args, generation),
        expected,
    })
}

// Codex stores the default for new threads separately from the CLI pointer.
// The adapter checks the generated provider definition and provider revision.
// Rebind the account revision and approved destination here as well.
pub(super) async fn restored_default(
    ctx: &Context<'_>,
    draft: &Value,
    generation: u64,
) -> Outcome<Value> {
    if ctx.action.id != "exchange.rollback" || draft["scope"] != "new_threads" {
        return Ok(Value::Null);
    }
    let Some(alias) = draft["changes"]["model_provider"]["after"].as_str() else {
        return Ok(Value::Null);
    };
    if !alias.starts_with("agentdrome_") {
        return Ok(Value::Null);
    }
    let data = read(ctx, "providers", "provider.list", json!({}), generation).await?;
    let row = rows(&data, "providers")?
        .iter()
        .find(|p| {
            if p["protocol"] != "responses" || !local(p, "codex") {
                return false;
            }
            let id = p["id"].as_str().unwrap_or_default();
            let hash = format!("{:x}", Sha256::digest(id.as_bytes()));
            alias == format!("agentdrome_{}", &hash[..20])
        })
        .ok_or_else(changed)?;
    destination(ctx, decode(fields(row, &["id", "revision"]))?, generation).await
}

pub(super) fn review(ctx: &Context<'_>, expected: &Value, draft: &Value) -> Outcome<Value> {
    let selection = &draft["selection"];
    let provider = &expected["provider"];
    let consistent = match ctx.action.id {
        "exchange.activate" => {
            draft["provider_id"] == provider["id"]
                && draft["revision"] == provider["revision"]
                && draft["model"] == provider["model"]
        }
        "exchange.deactivate" => {
            selection["before"] == expected["before"] && selection["after"].is_null()
        }
        "exchange.rollback" => {
            draft["id"] == expected["id"]
                && selection["before"] == expected["before"]
                && selection["after"] == expected["after"]
                && draft["scope"] == expected["scope"]
        }
        _ => false,
    };
    if !consistent || draft["status"] != "preview" || draft["app"] != ctx.scope.app {
        return Err(changed());
    }
    let impact = match draft["scope"].as_str() {
        Some("new_threads") => {
            "变更默认客户端新会话的配置和受管 CLI 选择。现有会话及独立受管实例保持原路由。"
        }
        Some("managed_cli") => {
            "仅更改下次受管 CLI 启动选择。客户端默认设置、登录状态和独立实例不变。"
        }
        _ => return Err(changed()),
    };
    Ok(
        json!({"scope":draft["scope"],"selection":selection,"changes":draft["changes"],
        "target":expected,"impact":impact,"recovery":"目标保留变更前的备份。回退需再次核对账号、目录修订和当前配置。"}),
    )
}

pub(super) fn verified(ctx: &Context<'_>, draft: &Value, result: &Value) -> Outcome<Value> {
    if result["status"] != "verified"
        || result["app"] != ctx.scope.app
        || result["scope"] != draft["scope"]
        || result["selection"] != draft["selection"]
        || result["provider_id"] != draft["provider_id"]
    {
        return Err(uncertain());
    }
    let id: Uuid = decode(result["backup_id"].clone()).map_err(|_| uncertain())?;
    ctx.app
        .core
        .store()
        .set(&key(ctx, id), &ctx.actor.owner)
        .map_err(|_| uncertain())?;
    Ok(fields(
        result,
        &[
            "status",
            "app",
            "scope",
            "provider_id",
            "revision",
            "selection",
            "backup_id",
        ],
    ))
}
