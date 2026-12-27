//! A per-instance grant must also constrain the SQL filter. Only an explicit
//! application-wide request under a global grant may include legacy rows
//! with no instance metadata.
use super::*;
use crate::management::authority;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    app: String,
    instance: Option<String>,
    app_wide: bool,
    channel: String,
    model: Option<String>,
    provider: Option<String>,
    source: Option<String>,
    tier: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    limit: u32,
    offset: u32,
    node: Option<String>,
}

pub(super) fn request(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let query: Page = decode(input)?;
    let global = authority::current(ctx.app, ctx.actor)?
        .is_none_or(|g| g.scopes.contains(ctx.action.permission));
    let host = &ctx.app.core.node;
    let hub_local = ctx.actor.local_to(ctx.app) && host.role == agentdrome_contracts::Role::Hub;
    scope(query, ctx.scope, &host.id, global, hub_local)
}

fn scope(query: Page, target: &Scope, home: &str, global: bool, hub_local: bool) -> Outcome<Value> {
    if query.app != target.app
        || query.instance.as_deref().unwrap_or("default") != target.instance
        || !matches!(query.channel.as_str(), "sessions" | "gateway")
        || !(1..=20).contains(&query.limit)
        || query.offset > 1_000_000
        || query.from.unwrap_or(0) < 0
        || query.from.unwrap_or(0) >= query.to.unwrap_or(i64::MAX)
    {
        return Err(invalid());
    }
    let node = query.node.as_deref().unwrap_or(home);
    if node != home && (!hub_local || !market::label(node)) {
        return Err(denied());
    }
    let mut args = json!({"app":query.app,"channel":query.channel,"node":node,"offset":query.offset,"limit":query.limit});
    if query.app_wide {
        if query.instance.is_some() || !global {
            return Err(denied());
        }
    } else {
        args["instance"] = json!(target.instance);
    }
    for (key, value) in [
        ("model", query.model),
        ("provider", query.provider),
        ("source", query.source),
        ("tier", query.tier),
    ] {
        if let Some(text) = value {
            if !market::label(&text) {
                return Err(invalid());
            }
            args[key] = json!(text);
        }
    }
    if let Some(start) = query.from {
        args["from"] = json!(start);
    }
    if let Some(end) = query.to {
        args["to"] = json!(end);
    }
    Ok(args)
}

pub(super) fn project(input: &Value, data: &Value) -> Outcome<Value> {
    let mut result = fields(
        data,
        &[
            "receipt",
            "scanned",
            "eligible",
            "repriced",
            "estimated_usd",
            "unknown",
            "unknown_reasons",
            "skipped",
            "has_more",
            "next_offset",
        ],
    );
    let updates = data["changes"].as_array().ok_or_else(invalid)?;
    if updates.len() > 20 || data["repriced"] != updates.len() || !data["receipt"].is_string() {
        return Err(invalid());
    }
    result["changes"] = json!(
        updates
            .iter()
            .map(|item| {
                let mut update = fields(item, &["node", "app", "id", "at", "model", "cost_usd"]);
                update["quote"] = fields(
                    &item["quote_v2"],
                    &[
                        "model",
                        "catalog",
                        "version",
                        "rule",
                        "tier_multiplier",
                        "provider_multiplier",
                        "reason",
                    ],
                );
                update
            })
            .collect::<Vec<_>>()
    );
    let mut filter = input.clone();
    let query = filter.as_object_mut().ok_or_else(invalid)?;
    for (key, display) in [("from", "window_start"), ("to", "window_end")] {
        if let Some(value) = query.remove(key) {
            query.insert(display.into(), value);
        }
    }
    filter["app_wide"] = json!(input.get("instance").is_none());
    result["filter"] = filter;
    result["impact"] = json!(
        "仅补齐当前账本本页已测量且金额未知的明细，写入估算金额。保留已有金额、日汇总和其他机器的副本。"
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_scoped_default_is_not_permission_for_unlabelled_records() {
        let target = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        let mut input =
            json!({"app":"codex","channel":"sessions","app_wide":true,"limit":10,"offset":0});
        let check = |input: &Value, global| {
            scope(
                decode(input.clone()).unwrap(),
                &target,
                "selected",
                global,
                false,
            )
        };
        assert!(check(&input, false).is_err());
        assert!(check(&input, true).unwrap().get("instance").is_none());
        input["app_wide"] = json!(false);
        let filtered = check(&input, false).unwrap();
        assert_eq!(filtered["instance"], "default");
        assert_eq!(filtered["node"], "selected");
        input["instance"] = json!("other");
        assert!(check(&input, false).is_err());
        input["instance"] = json!("default");
        input["node"] = json!("foreign");
        assert!(check(&input, true).is_err());
    }
}
