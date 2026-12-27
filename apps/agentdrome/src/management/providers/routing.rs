mod reapproval;

use super::{
    Context, Guard, Outcome, Value, Write, catalog, changed, decode, denied, empty, fields,
    invalid, json, query, rows, unconfirmed,
};
use agentdrome_contracts::{now, valid_id};
use serde::Deserialize;
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    id: Uuid,
    revision: u64,
    weight: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choices {
    generation: Option<Uuid>,
    candidates: Vec<Candidate>,
}

impl Choices {
    fn validate(&self) -> Outcome<()> {
        let mut ids = HashSet::new();
        if self
            .generation
            .is_some_and(|generation| generation.is_nil())
            || !(1..=8).contains(&self.candidates.len())
            || self.candidates.len() == 1 && self.candidates[0].weight != 1
            || !self.candidates.iter().all(|c| {
                !c.id.is_nil()
                    && ids.insert(c.id)
                    && c.revision > 0
                    && (1..=1000).contains(&c.weight)
            })
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    generation: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    generation: Uuid,
    caller: String,
    revision: u64,
    concurrency: u32,
    daily_budget: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Caller {
    pub caller: String,
    pub revision: u64,
}

async fn status(ctx: &Context<'_>, version: u64) -> Outcome<Value> {
    let result = query(ctx, "proxy", "proxy.status", json!({}), version).await?;
    if result["app"] != ctx.scope.app
        || !result["ready"].is_boolean()
        || result["enabled"] != result["route"].is_object()
    {
        return Err(changed());
    }
    // Only the checked-in controller can supply these pinned public records.
    Ok(fields(
        &result,
        &["app", "enabled", "ready", "route", "candidates", "message"],
    ))
}

pub(super) async fn ready(ctx: &Context<'_>, version: u64, generation: Uuid) -> Outcome<Value> {
    let status = status(ctx, version).await?;
    if status["ready"] != true || status["route"]["generation"] != json!(generation) {
        return Err(changed());
    }
    Ok(status["route"].clone())
}

pub(super) async fn callers(ctx: &Context<'_>, version: u64) -> Outcome<Value> {
    let data = query(ctx, "callers", "caller.list", json!({}), version).await?;
    if data["app"] != ctx.scope.app {
        return Err(changed());
    }
    Ok(fields(&data, &["app", "from", "to", "callers"]))
}

pub(super) fn rule(row: &Value) -> Value {
    fields(
        row,
        &[
            "caller",
            "revision",
            "enabled",
            "providers",
            "models",
            "concurrency",
            "daily_budget",
        ],
    )
}

pub(super) fn members(route: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(route).chain(
        route["routing"]["alternatives"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| &item["route"]),
    )
}

fn pins(route: &Value) -> Vec<Value> {
    members(route)
        .map(|r| json!({"id":r["provider_id"], "revision":r["provider_revision"]}))
        .collect()
}

async fn compare(ctx: &Context<'_>, input: Value, version: u64) -> Outcome<Value> {
    // No user-supplied health, session or authorization evidence is accepted.
    let choices: Choices = decode(input)?;
    choices.validate()?;
    let (providers, status) = tokio::try_join!(catalog::list(ctx, version), status(ctx, version))?;
    let at = now();
    let mut candidates = Vec::new();
    let mut authorized = Vec::new();
    for pin in choices.candidates {
        let item = providers
            .iter()
            .find(|row| row["id"] == json!(pin.id) && row["revision"] == pin.revision)
            .ok_or_else(changed)?;
        let mut row = fields(item, &["id", "revision", "model", "protocol"]);
        row["weight"] = json!(pin.weight);
        if let Some(evidence) = status["candidates"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|item| {
                item["provider_id"] == json!(pin.id) && item["provider_revision"] == pin.revision
            })
        {
            row["health"] = evidence["health"].clone();
            row["failures"] = evidence["failures"].clone();
            row["last_failure_at"] = evidence["last_failure_at"].clone();
            if evidence["quota_at"]
                .as_i64()
                .is_some_and(|t| (at - 300..=at).contains(&t))
            {
                row["quota_percent"] = evidence["quota_percent"].clone();
            }
        }
        authorized.push(fields(&row, &["id", "revision"]));
        candidates.push(row);
    }
    let primary = &candidates[0];
    let args = json!({"version":1,"now":at,"model":primary["model"],"fixed":primary["id"],
        "protocol":primary["protocol"],"authorized":authorized,"candidates":candidates,"allow_retry":false});
    let plans = query(ctx, "routing-fixed", "routing.compare", args, version).await?;
    if plans["network"] != false {
        return Err(changed());
    }
    Ok(fields(&plans, &["version", "network", "policies"]))
}

pub(super) async fn read(ctx: &Context<'_>, input: Value, version: u64) -> Outcome<Value> {
    match ctx.action.id {
        "providers.status" => {
            empty(&input)?;
            status(ctx, version).await
        }
        "providers.callers" => {
            empty(&input)?;
            callers(ctx, version).await
        }
        "providers.audit" => {
            let selected: Caller = decode(input)?;
            if !valid_id(&selected.caller) || selected.revision == 0 {
                return Err(invalid());
            }
            let directory = callers(ctx, version).await?;
            if !rows(&directory, "callers")?
                .iter()
                .any(|row| row["caller"] == selected.caller && row["revision"] == selected.revision)
            {
                return Err(changed());
            }
            let result = query(
                ctx,
                "callers",
                "caller.audit",
                json!({"caller":selected.caller,"limit":25}),
                version,
            )
            .await?;
            if result["app"] != ctx.scope.app
                || result["caller"] != selected.caller
                || rows(&result, "entries")?.len() > 25
            {
                return Err(changed());
            }
            let entries: Vec<_> = rows(&result, "entries")?
                .iter()
                .map(|row| {
                    fields(
                        row,
                        &[
                            "attempt",
                            "at",
                            "revision",
                            "provider_id",
                            "provider_revision",
                            "model",
                            "policy",
                            "reason",
                            "outcome",
                        ],
                    )
                })
                .collect();
            Ok(json!({"entries":entries}))
        }
        "providers.compare" => compare(ctx, input, version).await,
        "providers.history" => {
            let Page { offset } = decode(input)?;
            let data = query(
                ctx,
                "proxy",
                "proxy.history",
                json!({"offset":offset,"limit":20}),
                version,
            )
            .await?;
            Ok(fields(&data, &["items", "has_more", "next_offset"]))
        }
        _ => Err(invalid()),
    }
}

async fn request(ctx: &Context<'_>, input: Value, version: u64) -> Outcome<Write> {
    let args = match ctx.action.id {
        "providers.configure" => {
            let choices: Choices = decode(input)?;
            choices.validate()?;
            let primary = &choices.candidates[0];
            let alternatives = choices
                .candidates
                .iter()
                .skip(1)
                .map(|c| json!({"provider_id":c.id, "weight":c.weight}))
                .collect::<Vec<_>>();
            // Retry consent and raw-body filter approvals are never inferred.
            json!({"enabled":true,"provider_id":primary.id,"weight":primary.weight,
                "alternatives":alternatives,"allow_retry":false})
        }
        "providers.disable" => {
            let Generation { generation } = decode(input)?;
            if generation.is_nil() {
                return Err(invalid());
            }
            json!({"enabled":false})
        }
        "providers.caller" => {
            let Grant {
                generation,
                caller,
                revision,
                concurrency,
                daily_budget,
            } = decode(input)?;
            let route = ready(ctx, version, generation).await?;
            if !valid_id(&caller)
                || !(1..=64).contains(&concurrency)
                || !(1..=1_000_000).contains(&daily_budget)
            {
                return Err(invalid());
            }
            return Ok(Write::new(
                ctx,
                "callers",
                "caller.save",
                json!({
                    "caller":caller,"revision":revision,"concurrency":concurrency,"daily_budget":daily_budget,
                    "providers":pins(&route),"models":[route["model"]]
                }),
            ));
        }
        "providers.revoke" => {
            let Caller { caller, revision } = decode(input)?;
            if !valid_id(&caller) || revision == 0 {
                return Err(invalid());
            }
            return Ok(Write::new(
                ctx,
                "callers",
                "caller.revoke",
                json!({"caller":caller,"revision":revision}),
            ));
        }
        _ => return Err(invalid()),
    };
    Ok(Write::new(ctx, "proxy", "proxy.configure", args))
}

fn validate_plan(input: &Value, plan: &Value) -> Outcome<()> {
    if plan["before"]["generation"] != input["generation"] {
        return Err(changed());
    }
    if plan["enabled"] == false && plan["after"].is_null() && input.get("candidates").is_none() {
        return Ok(());
    }
    if plan["enabled"] != true {
        return Err(changed());
    }
    if members(&plan["before"]).any(|r| {
        r["filters"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    }) {
        return Err(denied());
    }
    let choices: Choices = decode(input.clone())?;
    let route = &plan["after"];
    if (choices.candidates.len() == 1) != route["routing"].is_null() {
        return Err(changed());
    }
    let mut actual = members(route);
    for (index, pin) in choices.candidates.into_iter().enumerate() {
        let row = actual.next().ok_or_else(changed)?;
        let weight = if route["routing"].is_null() {
            json!(1)
        } else if index == 0 {
            route["routing"]["weight"].clone()
        } else {
            route["routing"]["alternatives"][index - 1]["weight"].clone()
        };
        if row["provider_id"] != json!(pin.id)
            || row["provider_revision"] != pin.revision
            || weight != pin.weight
            || !row["filters"].is_null()
        {
            return Err(changed());
        }
    }
    if actual.next().is_some() || route["routing"]["allow_retry"] == true {
        return Err(changed());
    }
    Ok(())
}

pub(super) async fn preview(
    ctx: &Context<'_>,
    input: Value,
    version: u64,
) -> Outcome<(Value, Value)> {
    if ctx.action.id == super::REAPPROVE {
        return reapproval::preview(ctx, input, version).await;
    }
    let write = request(ctx, input.clone(), version).await?;
    let plan = write.preview(ctx, version).await?;
    let mut review = fields(&plan, &["app", "before", "after"]);
    if write.plugin == "proxy" {
        validate_plan(&input, &plan)?;
        review["impact"] = plan["message"].clone();
        review["recovery"] = json!("可重新核准原路由，旧进程的代理授权不会恢复。");
    } else {
        review["impact"] = json!(
            "调用方权限限定模型、供应商版本、并发和每日尝试次数。历史用量继续计入，新修订使旧授权失效。"
        );
        review["recovery"] = json!("重新核准所需限额，或撤销此调用方。");
    }
    Ok((review, plan))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, guard: Guard) -> Outcome<Value> {
    let (proxy, result) = if ctx.action.id == super::REAPPROVE {
        (true, reapproval::apply(ctx, input, &guard).await?)
    } else {
        let write = request(ctx, input, guard.generation).await?;
        (write.plugin == "proxy", write.apply(ctx, &guard).await?)
    };
    if proxy {
        if let Some(previous) = guard.preview["before"]["generation"].as_str() {
            ctx.app.management.console()?.proxy.revoke_managed(previous);
        }
        let current = status(ctx, guard.generation)
            .await
            .map_err(|_| unconfirmed())?;
        if current["route"] != result["after"]
            || current["enabled"] != result["enabled"]
            || current["enabled"] == true && current["ready"] != true
        {
            return Err(unconfirmed());
        }
        return Ok(fields(&current, &["enabled", "ready", "route"]));
    }
    let data = callers(ctx, guard.generation)
        .await
        .map_err(|_| unconfirmed())?;
    if result != guard.preview
        || !rows(&data, "callers")
            .map_err(|_| unconfirmed())?
            .iter()
            .any(|item| rule(item) == result["after"])
    {
        return Err(unconfirmed());
    }
    Ok(result["after"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_weights_must_match_confirmation() {
        let primary = Uuid::new_v4();
        let backup = Uuid::new_v4();
        let input = json!({"candidates":[{"id":primary,"revision":1,"weight":2},
            {"id":backup,"revision":3,"weight":7}]});
        let mut plan = json!({"before":null,"enabled":true,
        "after":{"provider_id":primary,"provider_revision":1,
            "routing":{"weight":2,"allow_retry":false,"alternatives":[
                {"route":{"provider_id":backup,"provider_revision":3},"weight":7}
            ]}}});
        assert!(validate_plan(&input, &plan).is_ok());
        plan["after"]["routing"]["alternatives"][0]["weight"] = json!(5);
        assert!(validate_plan(&input, &plan).is_err());
    }

    #[test]
    fn reject_unapproved_filters_retries_weights_and_stale_choices() {
        let id = Uuid::new_v4();
        let candidate = json!({"id":id,"revision":4,"weight":1});
        let input = json!({"candidates":[candidate]});
        let plan = json!({"before":null,"enabled":true,
            "after":{"provider_id":id,"provider_revision":4}});
        assert!(validate_plan(&input, &plan).is_ok());
        for extra in [
            "filters",
            "allow_retry",
            "args",
            "command",
            "api_key",
            "url",
            "origin",
            "plugin",
        ] {
            let mut choice = input.clone();
            choice[extra] = json!(true);
            assert!(decode::<Choices>(choice).is_err());
        }
        for weight in [0, 1001] {
            let mut choice = input.clone();
            choice["candidates"][0]["weight"] = json!(weight);
            assert!(decode::<Choices>(choice).unwrap().validate().is_err());
        }
        let repeated = json!({"candidates":[candidate,candidate]});
        assert!(decode::<Choices>(repeated).unwrap().validate().is_err());
        let mut stale = plan.clone();
        stale["after"]["provider_revision"] = json!(5);
        assert!(validate_plan(&input, &stale).is_err());
        let mut change = plan.clone();
        change["after"]["routing"] = json!({"allow_retry":true});
        assert!(validate_plan(&input, &change).is_err());
        let mut filtered = plan.clone();
        filtered["before"] = json!({"filters":[{"stage":"request"}]});
        assert!(validate_plan(&input, &filtered).is_err());
        let mut unreviewed = plan;
        unreviewed["after"]["filters"] = json!([{"stage":"event"}]);
        assert!(validate_plan(&input, &unreviewed).is_err());
    }
}
