//! Pin only the public identities of explicitly approved processors. This
//! controller never invokes them and never receives request or event bytes.
use super::{Host, Route, string};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Stage {
    Request,
    Privacy,
    Event,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Privacy => "privacy",
            Self::Event => "event",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    stage: Stage,
    id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    stage: Stage,
    id: String,
    version: String,
    digest: String,
    timeout_ms: u16,
    on_error: String,
}

impl Pin {
    fn valid(&self) -> bool {
        (1..=96).contains(&self.id.len())
            && self.id.as_bytes()[0].is_ascii_alphanumeric()
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && (1..=128).contains(&self.version.len())
            && self
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
            && self.digest.len() == 64
            && self
                .digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && self.timeout_ms == 2000
            && self.on_error == "stop"
    }

    fn resolved(ctx: &impl Host, stage: Stage) -> Option<Self> {
        let d = ctx
            .resolutions()?
            .get(format!("gateway.filter.{}", stage.name()))?;
        if d["bound"] != true
            || d["effect"] != "read"
            || d["permissions"] != json!(["model-content"])
            || d["requires"] != json!([])
            || d["grants"] != json!([])
        {
            return None;
        }
        let pin = Self {
            stage,
            id: string(d, "id").ok()?,
            version: string(d, "version").ok()?,
            digest: string(d, "digest").ok()?,
            timeout_ms: 2000,
            on_error: "stop".into(),
        };
        pin.valid().then_some(pin)
    }
}

pub(super) fn available(ctx: &impl Host, app: &str) -> Vec<Pin> {
    [Stage::Request, Stage::Privacy, Stage::Event]
        .into_iter()
        .filter(|stage| *stage != Stage::Request || app == "codex")
        .filter_map(|stage| Pin::resolved(ctx, stage))
        .collect()
}

fn check_order(pins: &[Pin]) -> Result<()> {
    ensure!(
        pins.len() <= 3
            && pins.windows(2).all(|p| p[0].stage < p[1].stage)
            && pins
                .iter()
                .enumerate()
                .all(|(i, p)| p.valid() && pins[..i].iter().all(|q| q.id != p.id)),
        "请依次确认请求转换、隐私处理和事件处理，每个阶段及处理器只能选择一次"
    );
    Ok(())
}

fn check_route(route: &Route, pins: &[Pin]) -> Result<()> {
    check_order(pins)?;
    // Compatibility check for an existing v1 pin. The host also checks the
    // selected implementation's source immediately before sending the body.
    ensure!(
        pins.is_empty() || (route.adapter.id == "gateway" && route.adapter.digest.is_none()),
        "仅内置协议实现可启用原文处理器"
    );
    ensure!(
        pins.iter().all(|p| p.stage != Stage::Request)
            || (route.app == "codex" && matches!(route.protocol.as_str(), "responses" | "chat")),
        "请求转换仅适用于 Responses 和 Chat Completions"
    );
    Ok(())
}

pub(super) fn prepare(ctx: &impl Host, route: &Route, input: &Value) -> Result<Vec<Pin>> {
    let Some(value) = input.get("filters") else {
        return Ok(vec![]);
    };
    let choices = Vec::<Consent>::deserialize(value).context("请逐项指定处理阶段和插件")?;
    ensure!(choices.len() <= 3, "最多三个处理阶段");
    let pins = choices
        .into_iter()
        .map(|c| {
            Pin::resolved(ctx, c.stage)
                .filter(|p| p.id == c.id)
                .context("请先明确绑定并核实每个处理器的版本和权限")
        })
        .collect::<Result<Vec<_>>>()?;
    check_route(route, &pins)?;
    Ok(pins)
}

pub(super) fn verify(ctx: &impl Host, route: &Route) -> Result<()> {
    check_route(route, &route.filters)?;
    for pin in &route.filters {
        ensure!(
            Pin::resolved(ctx, pin.stage).as_ref() == Some(pin),
            "原文处理器已改变，请重新核对配置"
        );
    }
    Ok(())
}

// A failure belongs to the original attempt, even after reconfiguration.
// Recheck its stored descriptors without consulting today's bindings.
pub(super) fn evidence(encoded: &str, failure: Option<&str>) -> Result<Vec<Pin>> {
    let pins = serde_json::from_str::<Vec<Pin>>(encoded).context("处理器记录无效")?;
    check_order(&pins)?;
    ensure!(
        failure.is_none_or(|stage| pins.iter().any(|pin| pin.stage.name() == stage)),
        "该次请求未授权此处理阶段"
    );
    Ok(pins)
}

/// The controller edits only one pin and mirrors it to existing alternatives.
/// Revocation never depends on a working upstream, account or implementation.
pub(super) fn change(
    ctx: &impl Host,
    call: &super::Call,
    db: &rusqlite::Connection,
    mut route: Route,
) -> Result<Value> {
    let stage = Stage::deserialize(&call.input["stage"])?;
    let id = string(&call.input, "id")?;
    let digest = string(&call.input, "digest")?;
    let allow = call.input["allow"]
        .as_bool()
        .context("请确认是否授予正文访问")?;
    let before = &route.filters;
    let old = before.iter().find(|pin| pin.stage == stage);
    let mut after: Vec<_> = before
        .iter()
        .filter(|pin| pin.stage != stage)
        .cloned()
        .collect();
    if allow {
        let pin = Pin::resolved(ctx, stage)
            .filter(|pin| pin.id == id && pin.digest == digest)
            .context("目标阶段的绑定或摘要已变化")?;
        ensure!(old != Some(&pin), "当前阶段已授权该版本");
        after.push(pin);
        after.sort_by_key(|pin| pin.stage);
        check_route(&route, &after)?;
    } else {
        ensure!(
            old.is_some_and(|pin| pin.id == id && pin.digest == digest),
            "未找到目标阶段的原授权"
        );
    }
    let report = json!({"app":call.app,"stage":stage,"allow":allow,"id":id,
        "digest":digest,"before":before,"after":after,"generation":route.generation});
    if call.phase == super::Phase::Apply {
        ensure!(call.preview.as_ref() == Some(&report), "代理或原授权已改变");
        route.assign_filters(after);
        route.assign_generation(uuid::Uuid::new_v4());
        ensure!(
            db.execute(
                "UPDATE routes SET body=?1 WHERE app=?2",
                (serde_json::to_string(&route)?, &call.app)
            )? == 1,
            "原授权已改变"
        );
        ensure!(
            super::load(db, &call.app)? == Some(route),
            "本机授权回读失败"
        );
    }
    Ok(report)
}
