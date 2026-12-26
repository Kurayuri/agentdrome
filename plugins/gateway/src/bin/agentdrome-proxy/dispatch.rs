//! Join caller grants with pinned routes before exposing any candidate to
//! a selector. A selector ranks references, never supplies a sending route.
use super::{
    Host, Route,
    attempts::{self, Health, Previous},
    load,
    quota::{self, Balance},
};
use agentdrome_plugin_sdk::Call;
use anyhow::{Context as _, Result, ensure};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    id: Uuid,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dispatch {
    pub generation: Uuid,
    pub boot: Uuid,
    pub attempt: Uuid,
    pub request_id: Uuid,
    pub session_hash: String,
    authorized: Option<Vec<Grant>>,
}

impl Dispatch {
    fn parse(input: &Value) -> Result<Self> {
        let req = Self::deserialize(input).map_err(|_| anyhow::anyhow!("无效的路由请求"))?;
        ensure!(
            ![req.generation, req.boot, req.attempt, req.request_id]
                .iter()
                .any(Uuid::is_nil)
                && req.session_hash.len() == 64
                && req
                    .session_hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && input.get("authorized").is_none_or(Value::is_array),
            "无效的路由标识"
        );
        Ok(req)
    }

    fn intersection(&self, route: &Route) -> Result<u8> {
        let mut grants = HashMap::new();
        if let Some(authorized) = &self.authorized {
            ensure!(authorized.len() <= 256, "授权列表过长");
            for g in authorized {
                ensure!(
                    !g.id.is_nil()
                        && g.revision > 0
                        && grants.insert(g.id.to_string(), g.revision).is_none(),
                    "无效或重复的供应商授权"
                );
            }
        }
        let mut mask = 0;
        for (index, (item, _)) in route.members().enumerate() {
            if self.authorized.is_none()
                || grants.get(&item.provider_id) == Some(&item.provider_revision)
            {
                mask |= 1 << index;
            }
        }
        Ok(mask)
    }
}

struct Candidate<'a> {
    route: &'a Route,
    weight: u16,
    health: Health,
    balance: Option<Balance>,
}

impl Candidate<'_> {
    fn input(&self) -> Value {
        json!({"id":self.route.provider_id,"revision":self.route.provider_revision,
            "protocol":self.route.protocol,"model":self.route.model,"weight":self.weight,
            "health":self.health.level(),"failures":self.health.failures,
            "last_failure_at":self.health.last_failure_at,
            "quota_percent":self.balance.map(|b|b.percent)})
    }

    fn status(&self) -> Value {
        json!({"provider_id":self.route.provider_id,"provider_revision":self.route.provider_revision,
            "health":self.health.level(),"failures":self.health.failures,
            "last_failure_at":self.health.last_failure_at,"blocked_until":self.health.blocked_until,
            "quota_percent":self.balance.map(|b|b.percent),"quota_at":self.balance.map(|b|b.at)})
    }
}

fn snapshot<'a>(
    ctx: &mut impl Host,
    node: &str,
    db: &Connection,
    now: i64,
    route: &'a Route,
    mask: u8,
    boot: Option<Uuid>,
) -> Result<Vec<Candidate<'a>>> {
    // Fixed and ordered dispatches need no ledger lookups. The local status
    // page shows available evidence regardless of the active strategy.
    let show_balance = boot.is_none()
        || route.routing.as_ref().is_some_and(|r| {
            !matches!(r.selector.id.as_str(), "routing-fixed" | "routing-ordered")
        });
    let mut candidates = vec![];
    for (index, (route, weight)) in route.members().enumerate() {
        if mask & (1 << index) == 0 {
            continue;
        }
        let health = attempts::health(db, route, boot, now)?;
        candidates.push(Candidate {
            route,
            weight,
            health,
            balance: None,
        });
    }
    if show_balance {
        let balances = quota::balances(ctx, candidates.iter().map(|c| c.route), node, now);
        for c in &mut candidates {
            c.balance = balances.get(c.route.provider_id.as_str()).copied();
        }
    }
    Ok(candidates)
}

pub(super) fn status(
    ctx: &mut impl Host,
    call: &Call,
    db: &Connection,
    now: i64,
    route: &Route,
) -> Result<Vec<Value>> {
    Ok(
        snapshot(ctx, &call.local_node, db, now, route, u8::MAX, None)?
            .iter()
            .map(Candidate::status)
            .collect(),
    )
}

pub(super) struct Selection<'a> {
    pub route: &'a Route,
    pub policy: String,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    id: String,
    revision: u64,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advice {
    version: u8,
    policy: String,
    decision: String,
    reason: String,
    candidates: Vec<Choice>,
    excluded: Vec<Choice>,
}

// Never copy free-form plugin output into local history or a host response.
fn reason(value: &str) -> String {
    match value {
        "fixed" | "half_open" | "healthy_order" | "unknown_health" | "session_weight"
        | "request_weight" | "effective_weight" => value,
        _ => "policy_selected",
    }
    .into()
}

fn validate<'a>(
    advice: Advice,
    selector: &str,
    candidates: &[Candidate<'a>],
    previous: &[Previous],
) -> Result<Option<Selection<'a>>> {
    let policy = advice.policy.as_str();
    let fixed = policy == "fixed";
    let expected = if previous.is_empty() { "send" } else { "retry" };
    let named = match selector {
        "routing-fixed" => Some("fixed"),
        "routing-ordered" => Some("ordered"),
        "routing-weighted" => Some("weighted"),
        _ => None,
    };
    ensure!(
        advice.version == 1
            && matches!(policy, "fixed" | "ordered" | "weighted")
            && named.is_none_or(|p| p == policy)
            && previous.iter().all(|p| p.policy == policy),
        "路由策略版本或类型不符"
    );
    if advice.decision == "stop" {
        return Ok(None);
    }
    let first = advice.candidates.first().context("策略未给出候选")?;
    ensure!(
        advice.decision == expected
            && advice.reason == first.reason
            && (!fixed || (previous.is_empty() && advice.candidates.len() == 1))
            && advice.candidates.len() + advice.excluded.len() == candidates.len(),
        "路由决策与请求不符"
    );
    let mut seen = HashSet::new();
    let mut winner = None;
    for (index, choice) in advice.candidates.iter().chain(&advice.excluded).enumerate() {
        let c = candidates
            .iter()
            .find(|c| {
                c.route.provider_id == choice.id && c.route.provider_revision == choice.revision
            })
            .context("策略返回未授权的路由")?;
        ensure!(seen.insert(&choice.id), "策略返回重复路由");
        if index >= advice.candidates.len() {
            continue;
        }
        ensure!(
            !previous.iter().any(|p| p.id == choice.id)
                && if fixed {
                    c.route.provider_id == candidates[0].route.provider_id
                } else {
                    c.health.level() != "unhealthy"
                        && !(policy == "weighted" && c.balance.is_some_and(|b| b.percent == 0.))
                },
            "策略返回不可用的路由"
        );
        if index == 0 {
            winner = Some(c.route)
        }
    }
    Ok(Some(Selection {
        route: winner.context("路由选择为空")?,
        policy: advice.policy,
        reason: reason(&advice.reason),
    }))
}

fn select<'a>(
    ctx: &mut impl Host,
    db: &Connection,
    req: &Dispatch,
    mask: u8,
    candidates: &[Candidate<'a>],
    previous: &[Previous],
    now: i64,
) -> Result<Option<Selection<'a>>> {
    let primary = candidates[0].route;
    let Some(routing) = &primary.routing else {
        // A G03 single-provider configuration cannot switch or retry.
        return Ok(Some(Selection {
            route: primary,
            policy: "fixed".into(),
            reason: "fixed".into(),
        }));
    };
    let mut input = json!({"version":1,"protocol":primary.protocol,"model":primary.model,
        "fixed":primary.provider_id,"now":now,"session_hash":req.session_hash,"request_id":req.request_id,
        "allow_retry":routing.allow_retry,
        "authorized":candidates.iter().map(|c|json!({"id":c.route.provider_id,
            "revision":c.route.provider_revision})).collect::<Vec<_>>(),
        "candidates":candidates.iter().map(Candidate::input).collect::<Vec<_>>(),
        "attempts":previous.iter().map(|p|json!({"id":p.id,"revision":p.revision,"state":p.state,
            "stream_started":false,"possibly_billed":false})).collect::<Vec<_>>()});
    // Older v1 implementations reject unknown fields. Only offer a
    // preference to a policy that explicitly declares support for it.
    if previous.is_empty()
        && routing.selector.id == "routing-weighted"
        && ctx
            .resolutions()
            .and_then(|r| r["routing.select"]["input_fields"].as_array())
            .is_some_and(|fields| fields.iter().any(|key| key == "preferred"))
        && let Some((id, revision, account)) = attempts::preferred(db, &primary.app, req, mask)?
        && candidates.iter().any(|c| {
            c.route.provider_id == id
                && c.route.provider_revision == revision
                && c.route.account_revision == account
                && c.health.level() == "healthy"
                && c.balance.is_none_or(|b| b.percent > 0.)
        })
    {
        input["preferred"] = json!({"id":id,"revision":revision});
    }
    let advice = serde_json::from_value(ctx.call("routing.select", input)?)?;
    validate(advice, &routing.selector.id, candidates, previous)
}

fn stop(reason: &str) -> Value {
    json!({"decision":"stop","reason":reason})
}

pub(super) fn dispatch(
    ctx: &mut impl Host,
    call: &Call,
    db: &Connection,
    now: i64,
) -> Result<Value> {
    let req = Dispatch::parse(&call.input)?;
    let Some(route) = load(db, &call.app)? else {
        return Ok(stop("route_disabled"));
    };
    if route.generation != req.generation || route.verify(ctx).is_err() {
        return Ok(stop("route_changed"));
    }
    let mask = req.intersection(&route)?;
    if mask & 1 == 0 {
        return Ok(stop("unauthorized"));
    }
    attempts::initialize(db)?;
    let Some(previous) = attempts::previous(db, &call.app, &req, mask, now)? else {
        return Ok(stop("attempt_conflict"));
    };
    let retry = route.routing.as_ref().is_some_and(|r| r.allow_retry);
    if !previous.is_empty() {
        if !retry || previous.iter().any(|p| p.policy == "fixed") {
            return Ok(stop("retry_not_allowed"));
        }
        if previous
            .iter()
            .any(|p| !matches!(p.state.as_str(), "unsubmitted" | "rejected"))
        {
            return Ok(stop("retry_unsafe"));
        }
        if previous.len() >= mask.count_ones() as usize {
            return Ok(stop("no_eligible_route"));
        }
    }
    let candidates = snapshot(ctx, &call.local_node, db, now, &route, mask, Some(req.boot))?;
    let selection = match select(ctx, db, &req, mask, &candidates, &previous, now) {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(stop("no_eligible_route")),
        Err(_) => return Ok(stop("invalid_selection")),
    };
    let number = previous.len() + 1;
    attempts::record(db, &req, mask, number, &selection, now)?;
    Ok(
        json!({"decision":if previous.is_empty(){"send"}else{"retry"},
        "policy":selection.policy,"reason":selection.reason,
        "allow_retry":retry && selection.policy!="fixed" && number<candidates.len(),
        "route":selection.route.single()}),
    )
}
