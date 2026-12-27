//! The v1 offline plugin checks source snapshots, branch ancestry and the
//! destination tree. Only this module constructs its mapping arrays. Source
//! paths remain target-side and no archive bytes are returned.
use super::{
    Context, Outcome,
    catalog::{Mapping, digest, hash},
    changed, denied, invalid, storage, unavailable,
};
use agentdrome_contracts::{Effect, Fault, Invoke};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) const PLUGIN: &str = "session-migration";

pub(super) fn invoke(action: &str, input: Value) -> Invoke {
    Invoke::new(format!("session_migration.{action}"), input).app("codex")
}

pub(super) async fn query(
    ctx: &Context<'_>,
    generation: u64,
    action: &str,
    input: Value,
) -> Outcome<Value> {
    let request = invoke(action, input);
    ctx.app
        .core
        .builtin_query(&request, PLUGIN, generation)
        .await
        .map_err(|_| unavailable())
}

pub(super) fn rows(data: &Value) -> Outcome<&[Value]> {
    data.as_array()
        .filter(|items| items.len() <= 64)
        .map(Vec::as_slice)
        .ok_or_else(changed)
}

fn uuid(value: &Value) -> Outcome<Uuid> {
    value
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(changed)
}

pub(super) fn parent(item: &Value) -> Outcome<Option<Uuid>> {
    let value = &item["parent_id"];
    (!value.is_null()).then(|| uuid(value)).transpose()
}

fn summary(item: &Value) -> Outcome<Value> {
    let project = item["project"].as_str().ok_or_else(changed)?;
    let provider = item["provider"].as_str().ok_or_else(changed)?;
    let bytes = item
        .get("bytes")
        .map(|v| v.as_u64().ok_or_else(changed))
        .transpose()?;
    Ok(json!({
        "session_id":uuid(&item["session_id"])?,
        "parent_id":parent(item)?,
        "archived":item["archived"].as_bool().ok_or_else(changed)?,
        "updated_at":item["updated_at"].as_u64().ok_or_else(changed)?,
        "bytes":bytes,
        "project_ref":&hash(project)[..12],
        "provider":if provider=="openai" {"openai"} else {"custom"},
    }))
}

pub(super) fn summaries(data: &Value) -> Outcome<Vec<Value>> {
    rows(data)?.iter().map(summary).collect()
}

pub(super) fn id<'a>(value: &'a Value, key: &str) -> Outcome<&'a str> {
    value[key]
        .as_str()
        .filter(|id| digest(id))
        .ok_or_else(changed)
}

pub(super) async fn verify(ctx: &Context<'_>, generation: u64, backup_id: &str) -> Outcome<Value> {
    let image = query(ctx, generation, "verify", json!({"backup_id":backup_id})).await?;
    if image["backup_id"] != backup_id
        || image["verified"] != true
        || image["started"] != false
        || image["turn_sent"] != false
        || rows(&image["sessions"])?.is_empty()
    {
        return Err(changed());
    }
    Ok(image)
}

pub(super) async fn restore_request(
    ctx: &Context<'_>,
    generation: u64,
    plan: &Mapping,
) -> Outcome<Invoke> {
    let image = verify(ctx, generation, &plan.backup_id).await?;
    let project = plan.project(ctx)?;
    let target = project.to_str().ok_or_else(invalid)?;
    let map = |field: &str, to: &str| -> Outcome<Vec<Value>> {
        let sources = rows(&image["sessions"])?
            .iter()
            .map(|s| s[field].as_str().ok_or_else(changed))
            .collect::<Outcome<BTreeSet<_>>>()?;
        Ok(sources
            .into_iter()
            .filter(|from| *from != to)
            .map(|from| json!({"from":from, "to":to}))
            .collect())
    };
    Ok(invoke(
        "restore",
        json!({"backup_id":plan.backup_id,"copy":plan.copy,
        "projects":map("project",target)?,"providers":map("provider","openai")?}),
    ))
}

pub(super) async fn preview(ctx: &Context<'_>, generation: u64, req: &Invoke) -> Outcome<Value> {
    let draft = ctx
        .app
        .core
        .builtin_preview(req, PLUGIN, generation, Effect::Write)
        .await
        .map_err(|_| unavailable())?;
    if draft["verified"] != true
        || draft["started"] != false
        || draft["turn_sent"] != false
        || !draft["changed"].is_boolean()
        || rows(&draft["sessions"])?.is_empty()
    {
        return Err(changed());
    }
    Ok(draft)
}

pub(super) fn write_error(error: Fault) -> Fault {
    match error.code.as_str() {
        "forbidden" => denied(),
        "conflict" => changed(),
        "storage_error" => storage(()),
        "outcome_unknown" => Fault::new("outcome_unknown", "请在目标节点重新核实副本。"),
        _ => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_projection_keeps_ancestry_and_omits_private_client_metadata() {
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let row = json!({
            "session_id":child, "parent_id":parent, "project":"/private/project",
            "provider":"private-provider", "title":"private-title", "updated_at":1,
            "archived":false,"bytes":20,"messages":["private-content"]
        });
        let projected = summary(&row).unwrap();
        assert_eq!(projected["session_id"], child.to_string());
        assert_eq!(projected["parent_id"], parent.to_string());
        assert_eq!(projected["provider"], "custom");
        assert!(!projected.to_string().contains("private"));
        for field in ["session_id", "parent_id", "archived", "updated_at", "bytes"] {
            let mut invalid = row.clone();
            invalid[field] = json!("private-client-diagnostic");
            assert!(summary(&invalid).is_err());
        }
    }

    #[test]
    fn faults_never_echo_inner_messages() {
        for code in [
            "forbidden",
            "conflict",
            "storage_error",
            "outcome_unknown",
            "other",
        ] {
            let fault = write_error(Fault::new(code, "private-client-diagnostic"));
            assert!(!fault.message.contains("private"));
        }
    }
}
