//! Backup, target mapping and materialization each require a separate reviewed
//! confirmation. Mapping approval never publishes a restored copy.
use super::{
    Context, Outcome, Plan,
    catalog::{Catalog, Mapping},
    changed, decode, empty, instances, invalid,
    native::{self, PLUGIN},
    unavailable,
};
use agentdrome_contracts::{Effect, Fault, Invoke};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Loaded {
    session_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verify {
    backup_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    session_ids: Vec<Uuid>,
    include_children: bool,
    copy: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    backup_id: String,
    workspace: String,
    copy: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    restore_id: String,
}

pub(super) async fn query(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let generation = ctx.app.core.generation().await;
    ctx.check()?;
    match ctx.action.id {
        "sessions.loaded" => {
            let form: Loaded = decode(input)?;
            let id = form.session_id;
            if id.is_nil() {
                return Err(invalid());
            }
            let report = native::query(ctx, generation, "socket", json!({"session_id":id})).await?;
            let status = report["status"].as_str().ok_or_else(unavailable)?;
            if report["session_id"] != id.to_string()
                || report["started"] != false
                || report["turn_sent"] != false
                || !matches!(
                    (status, &report["loaded"]),
                    ("ok", Value::Bool(_)) | ("offline" | "incomplete", Value::Null)
                )
            {
                return Err(unavailable());
            }
            Ok(json!({"session_id":id,"status":status,"loaded":report["loaded"]}))
        }
        "sessions.index" => {
            let form: Page = decode(input)?;
            if form.offset > 100_000 {
                return Err(invalid());
            }
            let result = native::query(
                ctx,
                generation,
                "list",
                json!({"offset":form.offset,"limit":20}),
            )
            .await?;
            let next = result["next_offset"].as_u64().filter(|n| *n <= 100_000);
            Ok(json!({"items":native::summaries(&result["items"])?,"next_offset":next}))
        }
        "sessions.history" => {
            empty(&input)?;
            Ok(Catalog::load(ctx)?.view())
        }
        "sessions.verify" => {
            let form: Verify = decode(input)?;
            Catalog::load(ctx)?.backup(&form.backup_id)?;
            let image = native::verify(ctx, generation, &form.backup_id).await?;
            Ok(json!({"backup_id":form.backup_id,"verified":true,
                "sessions":native::summaries(&image["sessions"])?}))
        }
        "sessions.workspaces" => {
            empty(&input)?;
            let names = instances::workspaces(ctx.app, ctx.actor)?;
            Ok(json!({"workspaces":names.into_iter().filter(|name|
                instances::workspace(ctx.app,ctx.actor,name).is_ok()).collect::<Vec<_>>()}))
        }
        _ => Err(invalid()),
    }
}

fn backup(input: Value) -> Outcome<Invoke> {
    let selected: Backup = decode(input)?;
    if selected.session_ids.is_empty()
        || selected.session_ids.len() > 64
        || selected.session_ids.iter().any(Uuid::is_nil)
    {
        return Err(invalid());
    }
    Ok(native::invoke("backup", json!(selected)))
}

async fn map(
    ctx: &Context<'_>,
    catalog: &Catalog,
    input: Value,
    generation: u64,
) -> Outcome<(Mapping, Value)> {
    let target: Map = decode(input)?;
    catalog.backup(&target.backup_id)?;
    let mapping = Mapping::new(ctx, target.backup_id, target.workspace, target.copy)?;
    let req = native::restore_request(ctx, generation, &mapping).await?;
    let draft = native::preview(ctx, generation, &req).await?;
    if draft["backup_id"] != mapping.backup_id {
        return Err(changed());
    }
    native::id(&draft, "restore_id")?;
    Ok((mapping, draft))
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    ctx.check()?;
    let catalog = Catalog::load(ctx)?;
    let generation = ctx.app.core.generation().await;
    let (draft, mapping, impact) = match ctx.action.id {
        "sessions.backup" => {
            let result = native::preview(ctx, generation, &backup(input)?).await?;
            (
                result,
                None,
                "在目标节点私有目录保留完整原生副本，可能含工具结果和隐藏上下文。备份内容不会发送给中心。",
            )
        }
        "sessions.map" => {
            let (mapping, result) = map(ctx, &catalog, input, generation).await?;
            (
                result,
                Some(mapping),
                "将所选分支映射到同一个已批准的工作区和原生 OpenAI 提供方。仅保存映射，尚未写入恢复目录。",
            )
        }
        "sessions.restore" => {
            let selected: Restore = decode(input)?;
            let mapping = catalog.mapping(&selected.restore_id)?;
            let req = native::restore_request(ctx, generation, mapping).await?;
            let result = native::preview(ctx, generation, &req).await?;
            if result["restore_id"] != selected.restore_id
                || result["backup_id"] != mapping.backup_id
            {
                return Err(changed());
            }
            (
                result,
                Some(mapping.clone()),
                "在目标节点的隔离目录恢复并验证分支。不会修改原始会话、登录客户端或发送消息。",
            )
        }
        _ => return Err(invalid()),
    };
    let backup_id = native::id(&draft, "backup_id")?;
    let sessions = native::summaries(&draft["sessions"])?;
    let review = json!({
        "digest":backup_id,"after":draft["restore_id"],"copy":draft["copy"],
        "target":mapping.as_ref().map(|m| json!({"workspace":m.workspace,"provider":"openai"})),
        "sessions":sessions,"impact":impact,
        "warning":if draft["changed"] == true {"将使用新的副本编号。"} else {"已存在相同且完整的副本，可直接复用。"}
    });
    Ok(Plan::new(
        review,
        json!({"revision":catalog.revision,"generation":generation,"draft":draft,"mapping":mapping}),
    ))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let mut catalog = Catalog::load(ctx)?;
    let generation = ctx.app.core.generation().await;
    if plan.guard["revision"] != catalog.revision || plan.guard["generation"] != generation {
        return Err(changed());
    }
    let draft = &plan.guard["draft"];
    let backup_id = native::id(draft, "backup_id")?;
    let core = &ctx.app.core;
    match ctx.action.id {
        "sessions.backup" => {
            let req = backup(input)?;
            let result = core
                .builtin_apply(&req, PLUGIN, generation, Effect::Write, draft, || {
                    // Reserve the expected digest once admitted. A crash after
                    // publication still leaves a target-side verification handle.
                    ctx.check()?;
                    catalog.remember(ctx, backup_id)
                })
                .await
                .map_err(native::write_error)?;
            let checked = native::verify(ctx, generation, backup_id)
                .await
                .map_err(|_| uncertain())?;
            if result != *draft || checked["sessions"] != draft["sessions"] {
                return Err(uncertain());
            }
            Ok(json!({"backup_id":backup_id,"verified":true}))
        }
        "sessions.map" => {
            let (mapping, current) = map(ctx, &catalog, input, generation).await?;
            if current != *draft || plan.guard["mapping"] != json!(mapping) {
                return Err(changed());
            }
            let id = native::id(draft, "restore_id")?;
            catalog.mappings.insert(id.to_owned(), mapping);
            catalog.save(ctx)?;
            Ok(json!({"backup_id":backup_id,"restore_id":id,"restored":false}))
        }
        "sessions.restore" => {
            let form: Restore = decode(input)?;
            let mapping = catalog.mapping(&form.restore_id)?;
            if draft["restore_id"] != form.restore_id || plan.guard["mapping"] != json!(mapping) {
                return Err(changed());
            }
            let req = native::restore_request(ctx, generation, mapping).await?;
            let result = core
                .builtin_apply(&req, PLUGIN, generation, Effect::Write, draft, || {
                    mapping.project(ctx)?;
                    ctx.check()
                })
                .await
                .map_err(native::write_error)?;
            // prepare validates the complete bundle including every branch.
            let session = &draft["sessions"][0]["session_id"];
            let checked = native::query(
                ctx,
                generation,
                "prepare",
                json!({"restore_id":form.restore_id,"session_id":session}),
            )
            .await
            .map_err(|_| uncertain())?;
            if result != *draft
                || checked["restore_id"] != form.restore_id
                || checked["session_id"] != *session
                || checked["started"] != false
                || checked["turn_sent"] != false
            {
                return Err(uncertain());
            }
            catalog
                .mappings
                .get_mut(&form.restore_id)
                .ok_or_else(unavailable)?
                .restored = true;
            catalog.save(ctx).map_err(|_| uncertain())?;
            Ok(
                json!({"restore_id":form.restore_id,"restored":true,"started":false,"turn_sent":false}),
            )
        }
        _ => Err(invalid()),
    }
}

fn uncertain() -> Fault {
    Fault::new("outcome_unknown", "需重新核实目标副本，未启动客户端。")
}
