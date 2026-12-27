//! V1 launch definitions are data. This form never accepts or returns an
//! executable, arguments, project path, or launch command. Dynamic W07 sessions
//! have separate storage and cannot be started by these operations.
use super::{Context, Plan, changed, decode, denied, invalid, safe, uncertain};
use crate::management::{contract::Owner, instances, login, storage};
use agentdrome_contracts::{Effect, Invoke, Outcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const OWNERS: &str = "management.handoff.definition-owners.v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    app: String,
    instance: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    app: String,
    instance: Option<String>,
    account_id: Uuid,
    name: String,
    workspace: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    app: String,
    instance: Option<String>,
    id: Uuid,
    revision: u64,
}

fn adapter(ctx: &Context<'_>, app: &str, instance: Option<&str>) -> Outcome<&'static str> {
    if ctx.scope.app != app
        || ctx.scope.instance != "default"
        || instance.unwrap_or("default") != "default"
        || !matches!(app, "codex" | "agy")
    {
        return Err(invalid());
    }
    agentdrome_native_spec::lookup(app)
        .map(|spec| spec.owner)
        .ok_or_else(invalid)
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 128
        && !value.starts_with('.')
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

fn owners(ctx: &Context<'_>) -> Outcome<BTreeMap<Uuid, Owner>> {
    Ok(ctx
        .app
        .core
        .store()
        .get(OWNERS)
        .map_err(storage)?
        .unwrap_or_default())
}

async fn native(ctx: &Context<'_>, generation: u64) -> Outcome<Vec<Value>> {
    let app = &ctx.scope.app;
    let request = Invoke::new("account.list", json!({})).app(app);
    let rows = ctx
        .app
        .core
        .builtin_query(&request, "accounts", generation)
        .await
        .map_err(safe)?;
    let mut eligible = vec![];
    for row in rows["accounts"].as_array().ok_or_else(changed)? {
        if row["app"] != *app || row["kind"] != "native" || row["custody"] != "local" {
            continue;
        }
        let id: Uuid = decode(row["id"].clone())?;
        if !ctx.actor.local_to(ctx.app)
            && login::bound_revision(ctx.app, ctx.actor, app, &id.to_string())
                .await
                .is_err()
        {
            continue;
        }
        eligible.push(json!({"id":id,"name":row["name"],"revision":row["revision"]}));
    }
    Ok(eligible)
}

fn folders(ctx: &Context<'_>) -> Outcome<Vec<String>> {
    let mut names = instances::workspaces(ctx.app, ctx.actor)?;
    names.retain(|name| instances::workspace(ctx.app, ctx.actor, name).is_ok());
    Ok(names)
}

async fn rows(ctx: &Context<'_>, owner: &str, generation: u64) -> Outcome<Vec<Value>> {
    let request = Invoke::new("instance.list", json!({})).app(&ctx.scope.app);
    let raw = ctx
        .app
        .core
        .builtin_query(&request, owner, generation)
        .await
        .map_err(safe)?;
    let owners = owners(ctx)?;
    let mut definitions = vec![];
    for row in raw["instances"].as_array().ok_or_else(changed)? {
        let id: Uuid = decode(row["id"].clone())?;
        if !ctx.actor.local_to(ctx.app) && owners.get(&id) != Some(&ctx.actor.owner) {
            continue;
        }
        definitions.push(
            json!({"id":id,"name":row["name"],"account_id":row["account_id"],
            "revision":row["revision"],"status":row["status"]}),
        );
    }
    Ok(definitions)
}

pub(super) async fn list(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let Read { app, instance } = decode(input)?;
    let owner = adapter(ctx, &app, instance.as_deref())?;
    let generation = ctx.app.core.generation().await;
    ctx.check()?;
    let definitions = rows(ctx, owner, generation).await?;
    let accounts = native(ctx, generation).await?;
    Ok(
        json!({"app":app,"owner":owner,"accounts":accounts,"definitions":definitions,"workspaces":folders(ctx)?}),
    )
}

struct Change {
    request: Invoke,
    owner: &'static str,
    review: Value,
    remove: Option<Uuid>,
}

async fn change(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Change> {
    ctx.check()?;
    match ctx.action.id {
        "handoff.create" => {
            let Create {
                app,
                instance,
                name,
                account_id,
                workspace,
            } = decode(input)?;
            let owner = adapter(ctx, &app, instance.as_deref())?;
            if !valid_name(&name) || !folders(ctx)?.contains(&workspace) {
                return Err(invalid());
            }
            let project = instances::workspace(ctx.app, ctx.actor, &workspace)?;
            let account = native(ctx, generation)
                .await?
                .into_iter()
                .find(|row| row["id"] == json!(account_id))
                .ok_or_else(denied)?;
            let request = Invoke::new(
                "instance.save",
                json!({"name":name,"account_id":account_id,
                "project":project,"args":[]}),
            )
            .app(&app);
            let review = json!({"app":app,"plugin":owner,"name":name,"workspace_name":workspace,
                "account":account,"impact":"仅保存一条 v1 启动定义，使用客户端默认参数，不登录也不启动进程。"});
            Ok(Change {
                request,
                owner,
                review,
                remove: None,
            })
        }
        "handoff.remove" => {
            let Remove {
                app,
                instance,
                id,
                revision,
            } = decode(input)?;
            let owner = adapter(ctx, &app, instance.as_deref())?;
            let definition = rows(ctx, owner, generation)
                .await?
                .into_iter()
                .find(|row| row["id"] == json!(id) && row["revision"] == revision)
                .ok_or_else(changed)?;
            let request = Invoke::new("instance.remove", json!({"id":id})).app(&app);
            let review = json!({"app":app,"plugin":owner,"before":definition,
                "impact":"只移除这一条 v1 启动定义，保留账号、客户端文件、会话和工作目录。"});
            Ok(Change {
                request,
                owner,
                review,
                remove: Some(id),
            })
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let generation = ctx.app.core.generation().await;
    let operation = change(ctx, input, generation).await?;
    let internal = ctx
        .app
        .core
        .builtin_preview(
            &operation.request,
            operation.owner,
            generation,
            Effect::Write,
        )
        .await
        .map_err(safe)?;
    ctx.check()?;
    Ok(Plan::new(
        operation.review,
        json!({"generation":generation,"internal":internal}),
    ))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let generation = plan.guard["generation"].as_u64().ok_or_else(changed)?;
    let operation = change(ctx, input, generation).await?;
    if operation.review != plan.review {
        return Err(changed());
    }
    let mut marks = owners(ctx)?;
    let result = ctx
        .app
        .core
        .builtin_apply(
            &operation.request,
            operation.owner,
            generation,
            Effect::Write,
            &plan.guard["internal"],
            || ctx.check(),
        )
        .await
        .map_err(safe)?;
    if result["status"] != "verified" {
        return Err(uncertain());
    }
    let id = match operation.remove {
        Some(id) if result["removed"] == json!(id) => {
            marks.remove(&id);
            id
        }
        Some(_) => return Err(uncertain()),
        None => {
            let record = &result["instance"];
            let id: Uuid = decode(record["id"].clone()).map_err(|_| uncertain())?;
            if record["account_id"] != operation.request.input["account_id"]
                || record["name"] != operation.request.input["name"]
                || record["project"] != operation.request.input["project"]
                || record["args"] != json!([])
            {
                return Err(uncertain());
            }
            marks.insert(id, ctx.actor.owner.clone());
            id
        }
    };
    ctx.app
        .core
        .store()
        .set(OWNERS, &marks)
        .map_err(|_| uncertain())?;
    Ok(json!({"id":id,"readback_verified":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_definition_cannot_accept_a_path_program_or_options() {
        for label in [
            "/real",
            "../other",
            "bad\\file",
            ".hidden",
            "strange\nname",
            "",
        ] {
            assert!(!valid_name(label));
        }
        assert!(valid_name("本机项目甲"));
        let input =
            json!({"app":"codex","name":"local","workspace":"default","account_id":Uuid::new_v4()});
        for field in ["args", "project", "command", "program", "id"] {
            let mut altered = input.clone();
            altered[field] = json!("extra");
            assert!(decode::<Create>(altered).is_err());
        }
    }
}
