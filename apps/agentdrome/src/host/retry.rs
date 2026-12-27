//! Retry a single suspension on the running host. A registry generation
//! alone cannot distinguish repeated failures with identical symptoms.
use super::invalid;
use agentdrome_contracts::{Fault, Outcome, valid_id};
use agentdrome_core::Core;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

fn stale() -> Fault {
    Fault::new("conflict", "Refresh runtime diagnostics before retrying")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    id: String,
    apply: bool,
}

pub(crate) fn plan(core: &Core, id: &str, expected: Option<u64>) -> Outcome<Value> {
    if !valid_id(id) {
        return Err(invalid());
    }
    let status = core.script_status();
    if status["mode"] != "service" {
        return Err(Fault::new("unavailable", "Retry requires a running host"));
    }
    let generation = status["generation"].as_u64().ok_or_else(stale)?;
    if expected.is_some_and(|value| value != generation) {
        return Err(stale());
    }
    let plugin = status["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| {
            row["plugin"] == id && row["generation"] == generation && row["retryable"] == true
        })
        .ok_or_else(stale)?;
    Ok(json!({
        "id":id,"generation":generation,"state":plugin["state"],
        "attempts":plugin["attempts"],"retry_id":plugin["retry_id"],
    }))
}

pub(crate) fn review(mut plan: Value) -> Value {
    if let Some(fields) = plan.as_object_mut() {
        fields.remove("retry_id");
    }
    plan
}

pub(crate) async fn apply(
    core: &Core,
    guard: &Value,
    check: impl Fn() -> Outcome<()> + Send + Sync,
) -> Outcome<Value> {
    let id = guard["id"].as_str().ok_or_else(stale)?;
    let generation = guard["generation"].as_u64().ok_or_else(stale)?;
    let approved: Uuid = serde_json::from_value(guard["retry_id"].clone()).map_err(|_| stale())?;
    let result = core
        .retry_script(id, generation, |current| {
            if current != approved {
                return Err(stale());
            }
            check()
        })
        .await?;
    Ok(review(result))
}

pub(super) async fn local(core: &Core, input: Value) -> Outcome<Value> {
    let Local {
        id,
        apply: confirmed,
    } = serde_json::from_value(input).map_err(|_| invalid())?;
    let guard = plan(core, &id, None)?;
    if confirmed {
        apply(core, &guard, || Ok(())).await
    } else {
        Ok(
            json!({"status":"preview","result":review(guard),"next":"Use --apply to retry this component once."}),
        )
    }
}
