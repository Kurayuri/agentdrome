//! Reader queries retain the legacy scoped origin, reviewed builtin and
//! generation pin. Only a fixed list of operations can obtain that origin.
use super::{Context, Outcome, Plan, access, changed, decode, denied, invalid, unavailable};
use agentdrome_contracts::{Effect, Fault, Invoke};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    grant_id: Uuid,
    input: Value,
}

fn command(id: &str, input: Value) -> Outcome<Invoke> {
    let keys: &[&str] = match id {
        "sessions.search" => &["scope", "query", "offset", "limit", "scan_offset"],
        "sessions.read" => &["id", "revision", "offset", "limit"],
        "sessions.storage" => &[],
        "sessions.export" => &["id", "revision"],
        "sessions.archive" => &["id", "revision", "archived"],
        "sessions.hide" => &["id", "revision", "hidden"],
        "sessions.import" => &["bundle"],
        _ => return Err(invalid()),
    };
    let fields = input.as_object().ok_or_else(invalid)?;
    if fields.keys().any(|key| !keys.contains(&key.as_str()))
        || keys.contains(&"revision") && !(input["revision"].is_string() && input["id"].is_string())
    {
        return Err(invalid());
    }
    let mut req = Invoke::new(id, input).app("codex");
    req.expected_plugin = Some("reader".into());
    Ok(req)
}

async fn request(ctx: &Context<'_>, input: Value) -> Outcome<(access::Grant, Invoke)> {
    let request: Request = decode(input)?;
    let grant = access::grant(ctx, request.grant_id).await?;
    Ok((grant, command(ctx.action.id, request.input)?))
}

pub(super) async fn query(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let (grant, req) = request(ctx, input).await?;
    grant.check(ctx)?;
    let reply = ctx
        .app
        .core
        .invoke(req, grant.origin())
        .await
        .map_err(|_| unavailable())?;
    if reply.status != "ok" || ctx.app.core.generation().await != grant.generation {
        return Err(denied());
    }
    grant.check(ctx)?;
    Ok(reply.result)
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let (grant, req) = request(ctx, input).await?;
    let draft = ctx
        .app
        .core
        .builtin_preview(&req, "reader", grant.generation, Effect::Write)
        .await
        .map_err(|_| unavailable())?;
    access::grant(ctx, grant.id).await?;
    if draft["native_modified"] != false || draft["changed"] != true {
        return Err(changed());
    }
    Ok(Plan::new(
        json!({
            "id":draft["id"], "revision":draft["revision"],
            "after":{"archived":draft["archived"],"hidden":draft["hidden"]},
            "impact":"仅修改此节点阅读器中的副本或分类。原生日志保持原样。",
        }),
        draft,
    ))
}

fn write_error(error: Fault) -> Fault {
    match error.code.as_str() {
        "forbidden" => denied(),
        "conflict" => changed(),
        "outcome_unknown" => Fault::new("outcome_unknown", "请重新检索并核实目标状态。"),
        _ => unavailable(),
    }
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let (grant, req) = request(ctx, input).await?;
    let result = ctx
        .app
        .core
        .builtin_apply(
            &req,
            "reader",
            grant.generation,
            Effect::Write,
            &plan.guard,
            || grant.check(ctx),
        )
        .await
        .map_err(write_error)?;
    if result != plan.guard || result["native_modified"] != false {
        return Err(changed());
    }
    Ok(json!({"changed":result["changed"],"native_modified":false}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_inputs_cannot_address_client_files_backups_or_other_implementations() {
        let selected = json!({"id":"n-example","revision":"stamp"});
        assert!(command("sessions.read", selected.clone()).is_ok());
        assert!(command("sessions.read", json!({"id":"n-example"})).is_err());
        for key in [
            "path",
            "app",
            "instance",
            "node",
            "command",
            "file",
            "capability",
            "plugin",
        ] {
            let mut form = selected.clone();
            form[key] = json!("other");
            assert!(command("sessions.read", form).is_err());
        }
        for operation in [
            "session_migration.backup",
            "sessions.restore",
            "sessions.resume",
            "plugin.start",
        ] {
            assert!(command(operation, json!({})).is_err());
        }
    }
}
