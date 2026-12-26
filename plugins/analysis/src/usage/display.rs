//! Project only the ranking. The original totals and trend are already final.
//! The display plugin receives unique application/model pairs and no metering data.
use super::{Key, Stats};
use crate::page::{Ledger, Page};
use agentdrome_metrics::{Total, text};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

pub(super) fn schema() -> Value {
    let names = json!({"type":"array","maxItems":256,"items":{"type":"object","additionalProperties":false,
        "required":["id"],"properties":{"id":{"type":"string"},"name":{"type":"string"},
            "hidden":{"type":"boolean"},"order":{"type":"integer"}}}});
    json!({"type":"object","additionalProperties":false,"title":"排行展示规则",
    "properties":{
        "view":{"type":"string","enum":["exact","base","series","family","custom"]},
        "candidate":{"type":"boolean"},"nodes":names,"models":names,
        "rules":{"type":"array","maxItems":64,"items":{"type":"object","additionalProperties":false,
            "required":["kind"],"properties":{"kind":{"type":"string"},
            "appType":{"type":"string"},"pattern":{"type":"string"},"target":{"type":"string"}}}}
    }})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Label {
    id: String,
    name: Option<String>,
    hidden: Option<bool>,
    order: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Input {
    candidate: bool,
    view: Option<String>,
    rules: Vec<Value>,
    nodes: Vec<Label>,
    models: Vec<Label>,
}

type Labels = BTreeMap<String, Label>;
type Models = BTreeMap<(String, String), String>;

fn index(labels: Vec<Label>) -> Result<Labels> {
    ensure!(labels.len() <= 256, "展示名称数量超过 256");
    let mut map = BTreeMap::new();
    for label in labels {
        text(&label.id)?;
        if let Some(name) = &label.name {
            text(name)?
        }
        ensure!(
            map.insert(label.id.clone(), label).is_none(),
            "同一展示 ID 不可重复"
        );
    }
    Ok(map)
}

pub(super) struct Plan {
    candidate: bool,
    view: String,
    rules: Vec<Value>,
    nodes: Labels,
    models: Labels,
}

impl Plan {
    pub fn new(input: Option<Value>) -> Result<Self> {
        let data: Input = serde_json::from_value(input.unwrap_or(json!({})))?;
        let view = data.view.unwrap_or_else(|| "exact".into());
        ensure!(
            data.rules.is_empty() == (view != "custom") && data.rules.len() <= 64,
            "仅 custom 视图需要 1 至 64 条规则"
        );
        Ok(Self {
            candidate: data.candidate,
            view,
            rules: data.rules,
            nodes: index(data.nodes)?,
            models: index(data.models)?,
        })
    }

    pub fn project(&self) -> bool {
        self.view != "exact" || self.candidate
    }

    fn project_models(
        &self,
        ledger: &mut Ledger<'_>,
        raw: &BTreeMap<Key, Stats>,
    ) -> Result<Models> {
        let pairs: BTreeSet<_> = raw
            .keys()
            .filter_map(|key| match key {
                Key::SourceModel(_, app, model) => Some((app, model)),
                _ => None,
            })
            .collect();
        let mut map = Models::new();
        let pairs: Vec<_> = pairs.into_iter().collect();
        for batch in pairs.chunks(1024) {
            let items: Vec<_> = batch
                .iter()
                .map(|(a, m)| json!({"app":a,"model":m}))
                .collect();
            let mut query = json!({"view":self.view,"items":items});
            if !self.rules.is_empty() {
                query["rules"] = json!(self.rules)
            }
            let result = ledger.project(self.candidate, query)?;
            let labels = result["items"]
                .as_array()
                .context("展示实现未返回模型分组")?;
            ensure!(
                labels.len() == batch.len() && result["view"] == self.view,
                "展示分组与样本不符"
            );
            for ((a, m), label) in batch.iter().copied().zip(labels) {
                ensure!(
                    label["app"] == *a && label["model"] == *m,
                    "展示实现改变了输入模型或顺序"
                );
                let group = label["group"].as_str().context("展示分组为空")?;
                text(group)?;
                map.insert((a.clone(), m.clone()), group.into());
            }
        }
        Ok(map)
    }

    pub fn rank(
        self,
        ledger: &mut Ledger<'_>,
        raw: BTreeMap<Key, Stats>,
        page: &Page,
        result: &mut Value,
    ) -> Result<()> {
        let names = self.project_models(ledger, &raw)?;
        let mut ranks = BTreeMap::<Key, Rank>::new();
        let mut hidden = Total::default();
        let mut count = 0;
        for (origin, stats) in raw {
            let mut key = origin.clone();
            if let Key::SourceModel(node, app, model) = key {
                let projected = names[&(app, model)].clone();
                key = match node {
                    Some(n) => Key::NodeModel(n, projected),
                    None => Key::Model(projected),
                };
            }
            let mut order = [i64::MAX; 2];
            let visible = match &mut key {
                Key::Node(n) => show(n, &self.nodes, &mut order[0]),
                Key::Model(m) => show(m, &self.models, &mut order[1]),
                Key::NodeModel(n, m) => {
                    show(n, &self.nodes, &mut order[0]) && show(m, &self.models, &mut order[1])
                }
                _ => true,
            };
            if !visible {
                count += 1;
                hidden.merge(&stats.total)?;
                continue;
            }
            let rank = ranks.entry(key).or_insert_with(|| Rank {
                order,
                ..Default::default()
            });
            rank.order = rank.order.min(order);
            rank.stats.total.merge(&stats.total)?;
            rank.stats.details.merge(&stats.details)?;
            rank.stats.daily.merge(&stats.daily)?;
            rank.stats.performance.merge(&stats.performance);
            rank.sources.push(origin);
        }
        let mut ranks: Vec<_> = ranks.into_iter().collect();
        // Stable ties keep the lexical key order from the BTreeMap.
        ranks.sort_by_key(|(_, r)| (r.order, Reverse(r.stats.total.cost_units())));
        result["group_count"] = json!(ranks.len());
        result["has_more"] = json!(page.has_more(ranks.len()));
        result["hidden_count"] = json!(count);
        result["hidden_total"] = hidden.value();
        result["groups"] = Value::Array(
            ranks
                .into_iter()
                .skip(page.offset)
                .take(page.limit)
                .map(|(key, rank)| rank.value(key))
                .collect(),
        );
        Ok(())
    }
}

fn show(value: &mut String, labels: &Labels, order: &mut i64) -> bool {
    let Some(label) = labels.get(value) else {
        return true;
    };
    if let Some(name) = &label.name {
        value.clone_from(name);
    }
    if let Some(n) = label.order {
        *order = n;
    }
    !label.hidden.unwrap_or(false)
}

#[derive(Default)]
struct Rank {
    order: [i64; 2],
    stats: Stats,
    sources: Vec<Key>,
}

impl Rank {
    fn value(self, key: Key) -> Value {
        let mut row = self.stats.value();
        let count = self.sources.len();
        let members: Vec<_> = self
            .sources
            .into_iter()
            .take(100)
            .map(|k| {
                let (label, filter) = k.display();
                json!({"label":label,"filter":filter})
            })
            .collect();
        row["label"] = key.display().0.into();
        row["filter"] = if count == 1 {
            members[0]["filter"].clone()
        } else {
            Value::Null
        };
        row["members"] = Value::Array(members);
        row["member_count"] = json!(count);
        row
    }
}
