//! Local, explicit retention over one source and one channel. A read-only
//! preview and the confirmed write build the same plan. Nothing is scheduled.
mod markers;
mod plan;
mod rollup;

use crate::{ledger, query};
use agentdrome_metrics::text;
use agentdrome_plugin_sdk::{Call, Capability, Effect, Phase, Visibility};
use anyhow::{Result, ensure};
pub use markers::*;
use plan::Plan;
pub(crate) use rollup::Membership;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;

const DAY: i64 = 86400;
const MAX_ROWS: usize = 50_000;
const MAX_GROUPS: usize = 5_000;

pub fn capability() -> Capability {
    Capability::new("telemetry.maintain","清理或压缩历史用量",Effect::Write)
        .visibility(Visibility::Local).resource("ledger")
        .description("仅操作本机账本。限定来源节点、应用、通道和完整 UTC 日，保留所有配额。不可撤销，执行前请备份。已清理的事件标记会阻止重传恢复。")
        .input(json!({"type":"object","additionalProperties":false,
            "required":["mode","node","app","channel","from","to","retain_days"],
            "properties":{
                "mode":{"type":"string","enum":["compact","purge"]},
                "node":{"type":"string","minLength":1,"maxLength":256},
                "app":{"type":"string","minLength":1,"maxLength":256},
                "channel":{"type":"string","enum":["sessions","gateway"]},
                "from":{"type":"integer","minimum":0},
                "to":{"type":"integer","minimum":86400},
                "retain_days":{"type":"integer","minimum":1,"maximum":36500}
            }}))
        .output(json!({"type":"object","required":["safe","verified","reason","details","days",
            "observations","rollups","before","after","receipt","ledger_snapshot"]}))
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Sessions,
    Gateway,
}

impl Channel {
    pub fn marker_origin(self) -> &'static str {
        match self {
            Self::Sessions => "retained_sessions",
            Self::Gateway => "retained_gateway",
        }
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Compact,
    Purge,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    node: String,
    app: String,
    channel: Channel,
    mode: Mode,
    from: i64,
    to: i64,
    retain_days: i64,
}

impl Scope {
    fn validate(&self) -> Result<()> {
        text(&self.node)?;
        text(&self.app)?;
        ensure!(
            self.from >= 0
                && self.to > self.from
                && self.to - self.from <= 366 * DAY
                && self.from % DAY == 0
                && self.to % DAY == 0,
            "select 1 to 366 full UTC days with an exclusive upper bound"
        );
        ensure!(
            (1..=36500).contains(&self.retain_days),
            "retain_days must be 1..36500"
        );
        Ok(())
    }

    fn guard(&self, db: &Connection) -> Result<&'static str> {
        if self.to > chrono::Utc::now().timestamp() / DAY * DAY - self.retain_days * DAY {
            return Ok("retention_window");
        }
        if self.channel == Channel::Sessions {
            let args = (&self.node, &self.app, self.from, self.to);
            if db
                .prepare(
                    "SELECT 1 FROM entries WHERE node=?1 AND app=?2 AND kind='usage' AND rank<4
                 AND until>?3 AND at<?4",
                )?
                .exists(args)?
            {
                return Ok("legacy_overlap");
            }
            if db
                .prepare(
                    "SELECT 1 FROM entries WHERE node=?1 AND app=?2 AND origin='proxy'
                AND at>=?3-600 AND at<?4+600",
                )?
                .exists(args)?
            {
                return Ok("proxy_overlap");
            }
        }
        Ok("")
    }

    fn summary(&self, db: &Connection) -> Result<Value> {
        query::summary(
            db,
            &serde_json::from_value(json!({
                "node":self.node,"app":self.app,"from":self.from,"to":self.to,"channel":self.channel
            }))?,
            false,
        )
    }
}

const SELECTED: &str = "FROM entries WHERE kind='usage' AND node=?1 AND app=?2
    AND at>=?3 AND at<?4 AND (until IS NULL OR until<=?4) AND (origin='gateway')=?5";

pub fn run(db: &Connection, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.phase, Phase::Preview | Phase::Apply)
            && !call.node.is_empty()
            && call.node == call.local_node
            && call.app.is_empty(),
        "expected a local ledger operation"
    );
    let scope: Scope = serde_json::from_value(call.input.clone())?;
    scope.validate()?;
    ledger::supported(db)?;
    // Purging removes the links. Check them while the current evidence
    // still exists, before even offering a destructive operation.
    check_ledger(db)?;
    let (details, days): (usize, usize) = db.query_row(
        &format!("SELECT count(*)-count(until),count(until) {SELECTED}"),
        params![
            scope.node,
            scope.app,
            scope.from,
            scope.to,
            scope.channel == Channel::Gateway
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let observations: u64 = db.query_row(
        "SELECT count(*) FROM entries WHERE kind='quota' AND node=?1 AND app=?2
            AND at>=?3 AND at<?4",
        (&scope.node, &scope.app, scope.from, scope.to),
        |row| row.get(0),
    )?;
    let before = scope.summary(db)?;
    let mut plan = Plan::build(db, &scope, details, days)?;
    let mut report = json!(&scope);
    let safe = plan.reason.is_empty();
    let after = if safe && scope.mode == Mode::Purge {
        query::Total::default().value()
    } else {
        before.clone()
    };
    report.as_object_mut().unwrap().extend(
        json!({
            "safe":safe,"verified":false,"reason":plan.reason,"details":details,"days":days,
            "observations":observations,"rollups":plan.rollups.len(),"before":before,"after":after,
            "ledger_snapshot":ledger::stamp(db)?
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    plan.hash.update(serde_json::to_vec(&report)?);
    report["receipt"] = json!(format!("{:x}", plan.hash.finalize_reset()));
    if call.phase == Phase::Apply {
        ensure!(safe, "unsafe maintenance selection");
        ensure!(
            call.preview.as_ref() == Some(&report),
            "ledger changed, preview maintenance again"
        );
        plan.execute(db, &scope)?;
        ensure!(
            scope.summary(db)? == report["after"],
            "maintenance totals differ from preview"
        );
    }
    report["verified"] = json!(call.phase == Phase::Apply);
    Ok(report)
}
