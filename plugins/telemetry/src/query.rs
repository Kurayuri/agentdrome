use crate::ledger::{Entry, Metric};
use agentdrome_metrics::{CostKind, Usage, money};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Channel {
    #[default]
    Sessions,
    Gateway,
}

impl Channel {
    // A request observed by the hub may also appear in the local session log.
    // Gateway measurements must remain visible even inside a compacted day.
    fn relation(self) -> &'static str {
        match self {
            Self::Sessions => "reported WHERE origin <> 'gateway'",
            Self::Gateway => "entries WHERE origin = 'gateway'",
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Filter {
    channel: Channel,
    node: Option<String>,
    app: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    provider: Option<String>,
    model: Option<String>,
    limit: Option<usize>,
    offset: usize,
}

impl Filter {
    fn bounds(&self) -> Result<(i64, i64)> {
        let from = self.from.unwrap_or(0);
        let to = self.to.unwrap_or(i64::MAX);
        ensure!(from >= 0 && to > from, "invalid query window");
        Ok((from, to))
    }
}

// Fixed 10^-18 USD units. Integer accumulation cannot lose low digits when
// very large amounts and tiny request prices appear in the same window.
#[derive(Default)]
pub struct Total {
    requests: u64,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    recorded: i128,
    estimate: i128,
    unknown: u64,
}

fn usd(units: i128) -> String {
    let digits = format!("{units:019}");
    let (left, right) = digits.split_at(digits.len() - 18);
    let fraction = right.trim_end_matches('0');
    if fraction.is_empty() {
        left.to_owned()
    } else {
        format!("{left}.{fraction}")
    }
}

impl Total {
    pub fn add(&mut self, u: &Usage) -> Result<()> {
        for (sum, n) in [
            (&mut self.requests, u.requests),
            (&mut self.input, u.input),
            (&mut self.output, u.output),
            (&mut self.read, u.cache_read),
            (&mut self.write, u.cache_write),
        ] {
            *sum = sum.checked_add(n).context("token count overflow")?;
        }
        if let Some(raw) = &u.cost_usd {
            let amount = money(raw)?;
            let units = amount
                .mantissa()
                .checked_mul(10i128.pow(18 - amount.scale()))
                .context("cost overflow")?;
            let sum = if u.cost_kind == CostKind::Recorded {
                &mut self.recorded
            } else {
                &mut self.estimate
            };
            *sum = sum.checked_add(units).context("cost overflow")?;
            self.recorded
                .checked_add(self.estimate)
                .context("cost overflow")?;
        } else {
            self.unknown += u.requests;
        }
        Ok(())
    }

    pub fn value(&self) -> Value {
        json!({"requests":self.requests,"input":self.input,"output":self.output,
            "cache_read":self.read,"cache_write":self.write,"recorded_usd":usd(self.recorded),
            "estimated_usd":usd(self.estimate),"cost_usd":usd(self.recorded+self.estimate),
            "unknown_requests":self.unknown})
    }
}

pub fn summary(db: &Connection, filter: &Filter, group: bool) -> Result<Value> {
    let (from, to) = filter.bounds()?;
    let mut query = db.prepare(&format!(
        "SELECT body FROM {} AND kind='usage'
        AND (?1 IS NULL OR node=?1) AND (?2 IS NULL OR app=?2)
        AND at>=?3 AND at<?4 AND (until IS NULL OR until<=?4)
        AND (?5 IS NULL OR provider=?5) AND (?6 IS NULL OR model=?6)",
        filter.channel.relation(),
    ))?;
    let mut rows = query.query(params![
        filter.node,
        filter.app,
        from,
        to,
        filter.provider,
        filter.model
    ])?;
    let mut total = Total::default();
    let mut groups = BTreeMap::<(String, String, String), Total>::new();
    while let Some(row) = rows.next()? {
        let entry: Entry = serde_json::from_str(&row.get::<_, String>(0)?)?;
        if let Metric::Usage(u) = entry.metric {
            total.add(&u)?;
            if group {
                groups
                    .entry((entry.node, u.app.clone(), u.model.clone()))
                    .or_default()
                    .add(&u)?;
            }
        }
    }
    let mut value = total.value();
    if group {
        value["groups"] = Value::Array(
            groups
                .into_iter()
                .map(|((node, app, model), sum)| {
                    let mut item = sum.value();
                    item["node"] = node.into();
                    item["app"] = app.into();
                    item["model"] = model.into();
                    item
                })
                .collect(),
        );
    }
    Ok(value)
}

pub fn history(db: &Connection, filter: &Filter, quota: bool) -> Result<Value> {
    let limit = filter.limit.unwrap_or(100);
    ensure!((1..=500).contains(&limit), "limit must be 1..500");
    let (from, to) = filter.bounds()?;
    let relation = if quota {
        Channel::Sessions
    } else {
        filter.channel
    }
    .relation();
    let mut query = db.prepare(&format!(
        "SELECT body FROM {relation} AND kind=?1
        AND (?2 IS NULL OR node=?2) AND (?3 IS NULL OR app=?3)
        AND at>=?4 AND at<?5 AND (until IS NULL OR until<=?5)
        AND (?6 IS NULL OR provider=?6) AND (?7 IS NULL OR model=?7)
        ORDER BY at DESC, node, app, id LIMIT ?8 OFFSET ?9",
    ))?;
    let kind = if quota { "quota" } else { "usage" };
    let mut rows = query.query(params![
        kind,
        filter.node,
        filter.app,
        from,
        to,
        filter.provider,
        if quota { None } else { filter.model.as_ref() },
        limit + 1,
        filter.offset
    ])?;
    let mut data = Vec::new();
    let mut size = 0;
    let mut more = false;
    while let Some(row) = rows.next()? {
        let body: String = row.get(0)?;
        size += body.len();
        if data.len() == limit || size > 4 * 1024 * 1024 {
            more = true;
            break;
        }
        let entry: Entry = serde_json::from_str(&body)?;
        let mut item = match entry.metric {
            Metric::Usage(u) => serde_json::to_value(u)?,
            Metric::Quota(q) => serde_json::to_value(q)?,
        };
        item["node"] = entry.node.into();
        data.push(item);
    }
    Ok(if quota {
        json!({"observations":data,"has_more":more})
    } else {
        json!({"records":data,"has_more":more})
    })
}
