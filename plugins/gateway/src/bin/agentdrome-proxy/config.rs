//! Preview and pin every candidate. The generation also covers the selector,
//! weights, order and retry consent. A committed candidate is always returned
//! to the sender as a plain G03 route, never a second set of alternatives.
use super::{Adapter, Host, Route, filters, plan, string};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Routing {
    pub selector: Adapter,
    weight: u16,
    alternatives: Vec<Alternative>,
    pub allow_retry: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Alternative {
    weight: u16,
    route: Route,
}

fn selector(ctx: &impl Host) -> Result<Adapter> {
    let selected = ctx
        .resolutions()
        .and_then(|v| v.get("routing.select"))
        .filter(|s| s["bound"] == true)
        .context("请先为该应用明确绑定路由策略")?;
    let id = string(selected, "id")?;
    let digest = selected["digest"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    ensure!(
        id == "routing-fixed" || digest.is_some(),
        "未核实的路由策略"
    );
    Ok(Adapter {
        id,
        version: string(selected, "version")?,
        digest,
    })
}

fn weight(input: &Value) -> Result<u16> {
    Ok(match input.get("weight") {
        None => 1,
        Some(v) => v
            .as_u64()
            .filter(|w| (1..=1000).contains(w))
            .context("权重应为 1 至 1000")? as u16,
    })
}

fn same_scope(primary: &Route, other: &Route) -> bool {
    primary.app == other.app
        && primary.protocol == other.protocol
        && primary.model == other.model
        && primary.adapter == other.adapter
        && primary.filters == other.filters
        && primary.generation == other.generation
        && other.routing.is_none()
}

pub(super) fn prepare(ctx: &mut impl Host, app: &str, input: &Value) -> Result<Route> {
    let id = string(input, "provider_id")?;
    let primary_weight = weight(input)?;
    let allow_retry = match input.get("allow_retry") {
        Some(v) => v.as_bool().context("请明确是否允许重试")?,
        None => false,
    };
    let extras = match input.get("alternatives") {
        Some(v) => v.as_array().context("无效的备选列表")?.as_slice(),
        None => &[],
    };
    ensure!(extras.len() <= 7, "最多添加七个备选供应商");
    let mut primary = plan(ctx, app, &id, Uuid::nil())?;
    primary.filters = filters::prepare(ctx, &primary, input)?;
    if extras.is_empty() {
        ensure!(!allow_retry, "请先指定备选供应商");
        return Ok(primary);
    }
    let selector = selector(ctx)?;
    let mut ids = HashSet::from([id]);
    let mut alternatives = Vec::new();
    for item in extras {
        let id = string(item, "provider_id")?;
        ensure!(ids.insert(id.clone()), "供应商不能重复");
        let mut route = plan(ctx, app, &id, Uuid::nil())?;
        route.filters.clone_from(&primary.filters);
        ensure!(
            same_scope(&primary, &route),
            "候选的应用、协议实现和完整模型必须一致"
        );
        alternatives.push(Alternative {
            weight: weight(item)?,
            route,
        });
    }
    primary.routing = Some(Routing {
        allow_retry: allow_retry && selector.id != "routing-fixed",
        selector,
        weight: primary_weight,
        alternatives,
    });
    Ok(primary)
}

impl Route {
    pub fn members(&self) -> impl Iterator<Item = (&Self, u16)> {
        let routing = self.routing.as_ref();
        std::iter::once((self, routing.map_or(1, |r| r.weight))).chain(
            routing
                .into_iter()
                .flat_map(|r| r.alternatives.iter().map(|a| (&a.route, a.weight))),
        )
    }

    pub fn single(&self) -> Self {
        let mut route = self.clone();
        route.routing = None;
        route
    }

    pub(super) fn assign_filters(&mut self, pins: Vec<filters::Pin>) {
        if let Some(routing) = &mut self.routing {
            for alt in &mut routing.alternatives {
                alt.route.filters.clone_from(&pins);
            }
        }
        self.filters = pins;
    }

    pub fn assign_generation(&mut self, generation: Uuid) {
        self.generation = generation;
        if let Some(r) = &mut self.routing {
            for alt in &mut r.alternatives {
                alt.route.generation = generation;
            }
        }
    }

    pub fn verify(&self, ctx: &mut impl Host) -> Result<()> {
        filters::verify(ctx, self)?;
        if let Some(r) = &self.routing {
            ensure!(
                (1..=7).contains(&r.alternatives.len())
                    && selector(ctx)? == r.selector
                    && r.alternatives.iter().all(|a| same_scope(self, &a.route))
                    && !(r.selector.id == "routing-fixed" && r.allow_retry),
                "路由策略或候选已改变"
            );
        }
        let mut ids = HashSet::new();
        for (route, weight) in self.members() {
            let mut live = plan(ctx, &self.app, &route.provider_id, self.generation)?;
            live.filters.clone_from(&self.filters);
            ensure!(
                (1..=1000).contains(&weight)
                    && ids.insert(&route.provider_id)
                    && live == route.single(),
                "路由绑定已改变"
            );
        }
        Ok(())
    }

    pub fn resolve(&self, ctx: &mut impl Host, input: &Value) -> Result<Value> {
        ensure!(
            input
                .get("generation")
                .is_none_or(|g| *g == json!(self.generation))
                && self.verify(ctx).is_ok(),
            "本机代理授权已失效，请重新核对配置"
        );
        if let Some(id) = input.get("provider_id") {
            ensure!(
                input.get("generation").is_some(),
                "指定供应商时需提供本次已核实的授权"
            );
            let (route, _) = self
                .members()
                .find(|(r, _)| r.provider_id == *id)
                .context("所选供应商不在授权路由内")?;
            return Ok(json!(route.single()));
        }
        Ok(json!(self))
    }
}
