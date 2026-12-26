use crate::{
    input,
    store::{active, midnight},
};
use agentdrome_metrics::observed::model;
use agentdrome_plugin_sdk::{Call, Phase, valid_id};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_CALLERS: usize = 256;
pub const MAX_REVISION: u64 = (1 << 53) - 1;

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub revision: u64,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub caller: String,
    pub revision: u64,
    pub providers: Vec<Provider>,
    pub models: Vec<String>,
    pub concurrency: u32,
    pub daily_budget: u32,
}

impl Policy {
    fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.caller) && self.revision <= MAX_REVISION,
            "调用方 ID 或版本错误"
        );
        ensure!(
            (1..=64).contains(&self.concurrency) && (1..=1_000_000).contains(&self.daily_budget),
            "并发或每日尝试次数超出范围"
        );
        let mut ids = HashSet::new();
        ensure!(
            (1..=16).contains(&self.providers.len())
                && self.providers.iter().all(|p| valid_id(&p.id)
                    && ids.insert(&p.id)
                    && (1..=MAX_REVISION).contains(&p.revision)),
            "选择 1 至 16 个不同的供应商并明确各自版本"
        );
        let mut models = HashSet::new();
        ensure!(
            (1..=32).contains(&self.models.len())
                && self
                    .models
                    .iter()
                    .all(|m| model(m).is_some() && models.insert(m)),
            "请选择 1 至 32 个不同的完整模型 ID"
        );
        Ok(())
    }

    fn verify_providers(
        &self,
        app: &str,
        mut lookup: impl FnMut(&str) -> Result<Value>,
    ) -> Result<()> {
        for pin in &self.providers {
            let p = lookup(&pin.id)?;
            ensure!(
                p["app"] == app
                    && p["id"] == pin.id
                    && p["revision"] == pin.revision
                    && p["custody"] == "local"
                    && p["assigned"] == false
                    && matches!(
                        (app, p["protocol"].as_str()),
                        ("codex", Some("responses" | "chat" | "anthropic"))
                            | ("agy", Some("gemini"))
                    ),
                "供应商版本、托管位置或应用协议已变，请重新选择"
            );
        }
        Ok(())
    }
}

pub struct Stored {
    pub policy: Policy,
    pub enabled: bool,
    pub day: i64,
    pub used: u32,
}

impl Stored {
    fn rule(&self) -> Value {
        let mut rule = json!(self.policy);
        rule["enabled"] = json!(self.enabled);
        rule
    }

    pub fn used_on(&self, day: i64) -> u32 {
        if day > self.day { 0 } else { self.used }
    }
}

pub fn get(db: &Connection, app: &str, caller: &str) -> Result<Option<Stored>> {
    ensure!(valid_id(caller), "调用方 ID 错误");
    let row = db
        .query_row(
            "SELECT policy,enabled,day,used FROM callers WHERE app=?1 AND caller=?2",
            [app, caller],
            |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    row.map(|(raw, enabled, day, used)| {
        let policy: Policy = serde_json::from_str(&raw).context("读取调用方设置失败")?;
        policy.validate()?;
        ensure!(
            policy.caller == caller && policy.revision > 0,
            "调用方设置与索引不一致"
        );
        Ok(Stored {
            policy,
            enabled,
            day,
            used,
        })
    })
    .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    caller: String,
    revision: u64,
}

pub fn change(
    db: &Connection,
    call: &Call,
    lookup: impl FnMut(&str) -> Result<Value>,
) -> Result<Value> {
    let app = &call.app;
    let enabled = call.capability == "caller.save";
    let (before, mut next) = if enabled {
        let rule: Policy = input(call)?;
        rule.validate()?;
        let old = get(db, app, &rule.caller)?;
        ensure!(
            rule.revision == old.as_ref().map_or(0, |p| p.policy.revision),
            "调用方版本已变化，请刷新后重试"
        );
        if old.is_none() {
            let count: usize =
                db.query_row("SELECT count(*) FROM callers WHERE app=?1", [app], |r| {
                    r.get(0)
                })?;
            ensure!(count < MAX_CALLERS, "应用的调用方数量已达上限");
        }
        rule.verify_providers(app, lookup)?;
        (old.as_ref().map(Stored::rule), rule)
    } else {
        // An obsolete or unavailable provider must never prevent revocation.
        let request: Revoke = input(call)?;
        let old = get(db, app, &request.caller)?.context("调用方不存在")?;
        ensure!(
            old.enabled && old.policy.revision == request.revision,
            "调用方已撤销或版本已变化，请刷新后重试"
        );
        (Some(old.rule()), old.policy)
    };
    ensure!(next.revision < MAX_REVISION, "版本号超出范围");
    next.revision += 1;
    let mut after = json!(next);
    after["enabled"] = json!(enabled);
    // Current usage changes with each admission. Never use it as the policy
    // revision, and never rewrite the counters when changing a rule.
    let plan = json!({"app":app,"before":before,"after":after});
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan),
        "请重新预览调用方授权"
    );
    db.execute(
        "INSERT INTO callers (app,caller,policy,enabled) VALUES (?1,?2,?3,?4)
        ON CONFLICT(app,caller) DO UPDATE SET policy=excluded.policy,enabled=excluded.enabled",
        params![app, next.caller, serde_json::to_string(&next)?, enabled],
    )?;
    ensure!(
        get(db, app, &next.caller)?.map(|p| p.rule()) == Some(after),
        "调用方授权回读失败"
    );
    Ok(plan)
}

pub fn list(db: &Connection, app: &str, at: i64) -> Result<Value> {
    let day = midnight(at);
    let mut query = db.prepare("SELECT caller FROM callers WHERE app=?1 ORDER BY caller")?;
    let mut rows = Vec::new();
    for id in query.query_map([app], |r| r.get::<_, String>(0))? {
        let caller = id?;
        let entry = get(db, app, &caller)?.context("未找到调用方")?;
        let used = entry.used_on(day);
        let skew = entry.day > day;
        let mut rule = entry.rule();
        rule["used"] = json!(used);
        rule["remaining"] = json!(if skew {
            0
        } else {
            entry.policy.daily_budget.saturating_sub(used)
        });
        rule["active"] = json!(active(db, app, &caller)?);
        rule["clock_skew"] = json!(skew);
        rows.push(rule);
    }
    Ok(json!({"app":app,"from":day,"to":day+86400,"callers":rows}))
}
