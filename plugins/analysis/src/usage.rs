mod display;
use crate::{
    page::{Entry, Ledger, Page},
    performance::Performance,
    window::{self, Granularity},
};
use agentdrome_metrics::{Total, Usage, query_schema};
use agentdrome_plugin_sdk::{Capability, Effect};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn capability() -> Capability {
    let mut input = query_schema("history");
    let f = &mut input["properties"];
    f["granularity"] = json!({"type":"string","enum":["hour","day","week","month"],"default":"day","title":"趋势时间粒度"});
    f["group_by"] = json!({"type":"string","enum":["model","node","node_model","app","provider","account"],"default":"model","title":"费用排行与性能统计分组"});
    f["utc_offset_minutes"] = window::offset_schema();
    f["display"] = display::schema();
    f["limit"]["title"] = json!("排行每页数量");
    f["offset"]["title"] = json!("排行起始位置");
    Capability::new("analysis.usage","用量、费用和请求性能", Effect::Read)
        .description("按固定时区统计明细与日汇总。跨桶日汇总计入总量并单列，不拆成虚构的小时。")
        .input(input)
        .output(json!({"type":"object","required":["total","details","daily","unbucketed","trend","groups","performance","group_count","has_more"]}))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Dimension {
    Node,
    Model,
    App,
    Account,
    Provider,
    NodeModel,
}

// Keep the grouping key separate from its display label. Identical account IDs
// on unrelated machines must never imply a shared account.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Node(String),
    Model(String),
    App(String),
    NodeModel(String, String),
    SourceModel(Option<String>, String, String),
    Mapped(String),
    Account(String, String, String),
    Provider(String),
    BoundProvider(String, String, String),
    Unknown,
}

impl Dimension {
    fn key(self, entry: &Entry<Usage>, project: bool) -> Key {
        let u = &entry.metric;
        let meta = u.metadata.as_ref();
        match self {
            Self::Node => Key::Node(entry.node.clone()),
            Self::App => Key::App(u.app.clone()),
            Self::Model | Self::NodeModel if project => Key::SourceModel(
                matches!(self, Self::NodeModel).then(|| entry.node.clone()),
                u.app.clone(),
                u.model.clone(),
            ),
            Self::Model => Key::Model(u.model.clone()),
            Self::NodeModel => Key::NodeModel(entry.node.clone(), u.model.clone()),
            Self::Provider => match meta.and_then(|m| m.provider_ref.clone()) {
                Some(id) => Key::BoundProvider(entry.node.clone(), u.app.clone(), id),
                None => Key::Provider(u.provider.clone()),
            },
            Self::Account => match (&entry.alias, meta.and_then(|m| m.account_ref.clone())) {
                (Some(alias), _) => Key::Mapped(alias.clone()),
                (_, Some(id)) => Key::Account(entry.node.clone(), u.app.clone(), id),
                _ => Key::Unknown,
            },
        }
    }
}

impl Key {
    fn display(self) -> (String, Value) {
        match self {
            Self::Node(n) => (n.clone(), json!({"node":n})),
            Self::Model(m) => (m.clone(), json!({"model":m})),
            Self::App(a) => (a.clone(), json!({"app":a})),
            Self::NodeModel(n, m) => (format!("{n} / {m}"), json!({"node":n,"model":m})),
            Self::SourceModel(Some(n), a, m) => (
                format!("{n} / {a} / {m}"),
                json!({"node":n,"app":a,"model":m}),
            ),
            Self::SourceModel(None, a, m) => (format!("{a} / {m}"), json!({"app":a,"model":m})),
            Self::Mapped(a) => (a.clone(), json!({"account_alias":a})),
            Self::Account(n, a, id) => (
                format!("{n} / {a} / {id}"),
                json!({"node":n,"app":a,"account_ref":id}),
            ),
            Self::BoundProvider(n, a, id) => (
                format!("{n} / {a} / {id}"),
                json!({"node":n,"app":a,"provider_ref":id}),
            ),
            Self::Provider(p) => (p.clone(), json!({"unbound_provider":p})),
            Self::Unknown => ("未归属".into(), Value::Null),
        }
    }
}

#[derive(Default)]
struct Stats {
    total: Total,
    details: Total,
    daily: Total,
    performance: Performance,
}

impl Stats {
    fn add(&mut self, u: &Usage) -> Result<()> {
        self.total.add(u)?;
        self.performance.observe(u);
        if u.end.is_some() {
            self.daily.add(u)
        } else {
            self.details.add(u)
        }
    }

    fn value(&self) -> Value {
        json!({"total":self.total.value(),"details":self.details.value(),"daily":self.daily.value(),
            "performance":self.performance.value()})
    }
}

pub fn report(ledger: &mut Ledger<'_>, mut query: Value) -> Result<Value> {
    let page = Page::take(&mut query, 100, 500)?;
    let offset = window::take_offset(&mut query)?;
    let fields = query.as_object_mut().unwrap();
    let granularity: Granularity =
        serde_json::from_value(fields.remove("granularity").unwrap_or(json!("day")))?;
    let group: Dimension =
        serde_json::from_value(fields.remove("group_by").unwrap_or(json!("model")))?;
    let display = display::Plan::new(fields.remove("display"))?;
    let mut overall = Stats::default();
    let mut unbucketed = Total::default();
    let mut trend = BTreeMap::<(i64, i64), Stats>::new();
    let mut groups = BTreeMap::<Key, Stats>::new();
    ledger.history(query, |entry| {
        let u = &entry.metric;
        overall.add(u)?;
        groups
            .entry(group.key(&entry, display.project()))
            .or_default()
            .add(u)?;
        let bucket = granularity.bounds(u.at, offset)?;
        if u.end
            .is_some_and(|end| matches!(granularity, Granularity::Hour) || end > bucket.1)
        {
            unbucketed.add(u)?;
        } else {
            trend.entry(bucket).or_default().add(u)?;
            ensure!(
                trend.len() <= 2048,
                "趋势超过 2048 个非空时间桶，请缩小范围或选择更粗粒度"
            );
        }
        Ok(())
    })?;
    let buckets: Vec<_> = trend
        .into_iter()
        .map(|((from, to), stats)| {
            let mut row = stats.value();
            row["from"] = json!(from);
            row["to"] = json!(to);
            row
        })
        .collect();
    let mut result = overall.value();
    result["granularity"] = json!(granularity);
    result["utc_offset_minutes"] = json!(offset);
    result["group_by"] = json!(group);
    display.rank(ledger, groups, &page, &mut result)?;
    result["trend"] = Value::Array(buckets);
    result["unbucketed"] = unbucketed.value();
    Ok(result)
}
