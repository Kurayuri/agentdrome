//! Ranking pagination is independent from the cursor used to read the ledger.
//! Do not return an apparently complete total if a later page is inconsistent.
use agentdrome_metrics::{Observation, Usage, text};
use anyhow::{Context as _, Result, ensure};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;

type Reader<'a> = dyn FnMut(&str, Value) -> Result<Value> + 'a;

pub struct Ledger<'a> {
    read: Box<Reader<'a>>,
    pages: usize,
    snapshot: Option<String>,
}

pub struct Entry<T> {
    pub node: String,
    pub alias: Option<String>,
    pub metric: T,
}

pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Page {
    pub fn take(query: &mut Value, default: usize, max: usize) -> Result<Self> {
        let fields = query.as_object_mut().context("expected filter object")?;
        let offset = serde_json::from_value(fields.remove("offset").unwrap_or(json!(0)))?;
        let limit = serde_json::from_value(fields.remove("limit").unwrap_or(json!(default)))?;
        ensure!((1..=max).contains(&limit), "invalid page size");
        Ok(Self { offset, limit })
    }

    pub fn has_more(&self, count: usize) -> bool {
        self.offset.saturating_add(self.limit) < count
    }
}

impl<'a> Ledger<'a> {
    pub fn new(read: impl FnMut(&str, Value) -> Result<Value> + 'a) -> Self {
        Self {
            read: Box::new(read),
            pages: 0,
            snapshot: None,
        }
    }

    pub fn history(
        &mut self,
        query: Value,
        mut visit: impl FnMut(Entry<Usage>) -> Result<()>,
    ) -> Result<()> {
        self.scan(
            "telemetry.history",
            "records",
            query,
            |entry: Entry<Usage>| {
                entry.metric.validate()?;
                visit(entry)
            },
        )
    }

    pub fn project(&mut self, candidate: bool, query: Value) -> Result<Value> {
        ensure!(self.pages < 256, "需要读取过多页面，请缩小查询范围");
        self.pages += 1;
        let op = if candidate {
            "model-rules.compare"
        } else {
            "display.resolve"
        };
        (self.read)(op, query)
    }

    pub fn observations(
        &mut self,
        query: Value,
        mut visit: impl FnMut(Entry<Observation>) -> Result<()>,
    ) -> Result<()> {
        self.scan(
            "telemetry.quota",
            "observations",
            query,
            |entry: Entry<Observation>| {
                entry.metric.validate()?;
                visit(entry)
            },
        )
    }

    fn scan<T: DeserializeOwned>(
        &mut self,
        op: &str,
        key: &str,
        mut query: Value,
        mut visit: impl FnMut(Entry<T>) -> Result<()>,
    ) -> Result<()> {
        let mut seen = HashSet::new();
        let mut last = i64::MAX;
        query["limit"] = json!(500);
        loop {
            ensure!(
                self.pages < 256,
                "分析需要读取过多页面，请缩小时间或节点范围"
            );
            query["offset"] = json!(seen.len());
            let mut response = (self.read)(op, query.clone())?;
            let snapshot = response
                .get("snapshot")
                .map(|v| v.as_str().context("invalid snapshot"))
                .transpose()?;
            if self.pages == 0 {
                self.snapshot = snapshot.map(str::to_owned);
            } else {
                ensure!(
                    self.snapshot.as_deref() == snapshot,
                    "分页读取期间账本有更新，请重新查询"
                );
            }
            self.pages += 1;
            let more = response["has_more"].as_bool().context("missing has_more")?;
            let rows = response[key]
                .as_array_mut()
                .context("missing history page")?;
            ensure!(
                rows.len() <= 500 && !(more && rows.is_empty()),
                "invalid history page"
            );
            for mut row in rows.drain(..) {
                let fields = row.as_object_mut().context("invalid history row")?;
                let node: String =
                    serde_json::from_value(fields.remove("node").context("missing node")?)?;
                text(&node)?;
                let alias = fields
                    .remove("account_alias")
                    .map(serde_json::from_value)
                    .transpose()?;
                let app = row["app"].as_str().context("missing app")?;
                let id = row["id"].as_str().context("missing id")?;
                let at = row["at"].as_i64().context("missing time")?;
                // Older owners may omit the snapshot. Still reject reordered or
                // overlapping pages instead of silently counting rows twice.
                ensure!(
                    last >= at && seen.insert((node.clone(), app.to_owned(), id.to_owned())),
                    "查询期间记录顺序或内容改变，请重新查询"
                );
                last = at;
                visit(Entry {
                    node,
                    alias,
                    metric: serde_json::from_value(row)?,
                })?;
            }
            if !more {
                break;
            }
        }
        Ok(())
    }
}
