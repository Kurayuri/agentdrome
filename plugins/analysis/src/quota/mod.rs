//! Quota samples retain the exact issuing identity. A display alias does not
//! prove shared balances or permit combining different target revisions.
mod cycle;
mod forecast;
mod point;
mod selection;

use crate::{
    page::{Ledger, Page},
    window,
};
use agentdrome_metrics::{TargetRef, Usage, query_schema};
use agentdrome_plugin_sdk::{Capability, Effect};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use cycle::{Cycles, split};
use point::{Point, chart};
use selection::Selection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn capability() -> Capability {
    let mut input = query_schema("quota");
    let f = &mut input["properties"];
    f["metric"] = json!({"type":"string","title":"配额指标键"});
    f["channel"] = json!({"type":"string","enum":["sessions","gateway"],"default":"sessions","title":"周期费用的用量渠道"});
    f["utc_offset_minutes"] = window::offset_schema();
    f["limit"] =
        json!({"type":"integer","minimum":1,"maximum":100,"default":20,"title":"每页曲线数量"});
    f["offset"]["title"] = json!("曲线起始位置");
    Capability::new("analysis.quota","配额周期与消耗趋势", Effect::Read)
        .description("按观测时间比较本周期和上周期。只统计有账号或供应商归属证据的周期费用。")
        .input(input)
        .output(json!({"type":"object","required":["series","series_count","has_more","failed_observations"]}))
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Subject {
    node: String,
    app: String,
    provider: String,
    // TargetRef is closed and serialized in a deterministic field order.
    target: Option<String>,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Key {
    subject: Subject,
    replaced_at: Option<i64>,
    metric: String,
    unit: Option<String>,
}

struct Binding {
    subject: Subject,
    earliest: i64,
    replaced_at: Option<i64>,
}

struct History {
    target: Option<TargetRef>,
    alias: Option<String>,
    label: String,
    latest_failed: bool,
    points: Vec<Point>,
}

struct Series {
    key: Key,
    history: History,
    cycles: Cycles,
}

impl Series {
    fn bound(&self) -> bool {
        self.history
            .target
            .as_ref()
            .is_some_and(|t| t.account_ref.is_some() || t.provider_ref.is_some())
    }

    fn accepts(&self, node: &str, u: &Usage) -> bool {
        let Some(t) = self.history.target.as_ref() else {
            return false;
        };
        let Some(m) = &u.metadata else {
            return false;
        };
        self.bound()
            && self.key.subject.node == node
            && self.key.subject.app == u.app
            && (t.account_ref.is_none() || t.account_ref == m.account_ref)
            && (t.provider_ref.is_none() || t.provider_ref == m.provider_ref)
    }

    fn render(self, limit: usize) -> Value {
        let who = &self.key.subject;
        json!({"node":who.node,"app":who.app,"provider":who.provider,"target_v2":self.history.target,
            "account_alias":self.history.alias,"replaced_at":self.key.replaced_at,"key":self.key.metric,"label":self.history.label,
            "unit":self.key.unit,"points":chart(&self.history.points,limit),"point_count":self.history.points.len(),
            "current":self.cycles.current.as_ref().map(|c|c.value(self.bound())),
            "previous":self.cycles.previous.as_ref().map(|c|c.value(self.bound()))})
    }
}

pub fn report(ledger: &mut Ledger<'_>, mut query: Value) -> Result<Value> {
    let page = Page::take(&mut query, 20, 100)?;
    let offset = window::take_offset(&mut query)?;
    let fields = query.as_object_mut().unwrap();
    let metric: Option<String> = fields
        .remove("metric")
        .map(serde_json::from_value)
        .transpose()?;
    let channel = fields.remove("channel").unwrap_or(json!("sessions"));
    let now = Utc::now().timestamp() + 1;
    let end = fields
        .entry("to")
        .or_insert_with(|| json!(now))
        .as_i64()
        .context("invalid end")?;
    // Date pickers include the entire last day. Future hours must not age
    // out the latest observation or make a pending reset appear historical.
    let to = now.min(end);
    let from = query["from"].as_i64().unwrap_or(0);
    ensure!(from >= 0 && end > from, "invalid query window");
    if to > from {
        query["to"] = json!(to);
    }
    let mut subjects = BTreeMap::<Key, History>::new();
    let mut failures = BTreeSet::new();
    let mut targets = BTreeMap::new();
    let mut count = 0;
    let mut failed = 0;
    let (selection, scan) = Selection::split(&query)?;
    ledger.observations(scan, |entry| {
        let q = entry.metric;
        if q.at >= to {
            return Ok(());
        }
        let matches = selection.matches(&q, entry.alias.as_deref());
        let who = Subject {
            node: entry.node,
            app: q.app,
            provider: q.provider,
            target: q.target.as_ref().map(serde_json::to_string).transpose()?,
        };
        // Newest-first history. A newer target binding ends the previous
        // identity's cost interval and suppresses predictions from that identity.
        let replaced_at = q.target.as_ref().and_then(|target| {
            let slot = (who.node.clone(), who.app.clone(), target.id.clone());
            let latest = targets.entry(slot).or_insert_with(|| Binding {
                subject: who.clone(),
                earliest: q.at,
                replaced_at: None,
            });
            if latest.subject != who {
                latest.subject = who.clone();
                latest.replaced_at = Some(latest.earliest);
            }
            latest.earliest = q.at;
            latest.replaced_at
        });
        if !matches {
            return Ok(());
        }
        let visible = selection.includes_status(&q.status);
        if q.status != "ok" {
            failed += usize::from(visible);
            failures.insert((who, replaced_at));
            return Ok(());
        }
        if !visible {
            return Ok(());
        }
        for m in q.metrics {
            if metric.as_ref().is_some_and(|k| k != &m.key) {
                continue;
            }
            count += 1;
            ensure!(
                count <= 250_000 && subjects.len() <= 8192,
                "配额样本过多，请缩小范围或指定指标"
            );
            let key = Key {
                subject: who.clone(),
                replaced_at,
                metric: m.key.clone(),
                unit: m.unit.clone(),
            };
            let history = subjects.entry(key).or_insert_with(|| History {
                target: q.target.clone(),
                alias: entry.alias.clone(),
                label: m.label.clone(),
                // The first successful point follows all newer failures,
                // including any in this same second with a higher ID.
                latest_failed: failures.contains(&(who.clone(), replaced_at)),
                points: Vec::new(),
            });
            history.points.push(Point::new(q.at, m));
        }
        Ok(())
    })?;
    let series_count = subjects.len();
    let mut selected: Vec<_> = subjects
        .into_iter()
        .skip(page.offset)
        .take(page.limit)
        .map(|(key, mut history)| {
            // telemetry.quota returns latest first, breaking ties by observation ID.
            history.points.reverse();
            let cycles = split(&history.points, to, history.latest_failed, key.replaced_at);
            Series {
                key,
                history,
                cycles,
            }
        })
        .collect();

    // Match proof from the target itself. A provider display name alone cannot
    // select costs. One history pass covers every matching series on this page.
    if selected.iter().any(Series::bound) {
        let mut usage = json!({"from":from,"to":to,"channel":channel});
        for k in ["node", "app", "account_ref", "account_alias", "account_map"] {
            if let Some(v) = query.get(k) {
                usage[k] = v.clone();
            }
        }
        ledger.history(usage, |row| {
            for s in &mut selected {
                if s.accepts(&row.node, &row.metric) {
                    s.cycles.add_cost(&row.metric)?;
                }
            }
            Ok(())
        })?;
    }
    let point_limit = 500.min(24000 / selected.len().max(1));
    let series: Vec<_> = selected
        .into_iter()
        .map(|s| s.render(point_limit))
        .collect();
    Ok(
        json!({"series":series,"series_count":series_count,"has_more":page.has_more(series_count),
        "failed_observations":failed,"utc_offset_minutes":offset,"channel":channel,"from":from,"to":end,"as_of":to}),
    )
}

#[cfg(test)]
mod tests;
