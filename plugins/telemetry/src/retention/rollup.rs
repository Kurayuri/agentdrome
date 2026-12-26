//! A compacted row is additive. It represents exactly its linked identities,
//! not every future request in its day. Group on every filterable dimension.
use super::{Channel, DAY};
use crate::ledger::{Entry, Metric};
use agentdrome_metrics::{CostKind, Total, Usage};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Groups {
    index: BTreeMap<Vec<u8>, usize>,
    groups: Vec<Group>,
}

struct Group {
    template: Usage,
    total: Total,
    hash: Sha256,
}

fn identity(mut hash: Sha256, row: &Usage) -> Result<String> {
    hash.update(serde_json::to_vec(row)?);
    Ok(format!("retained:{:x}", hash.finalize()))
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct GroupKey {
    node: String,
    app: String,
    day: i64,
    source: String,
    id: String,
}

/// Ledger and backup rows are ordered by (node, kind, app, id). Retired
/// markers precede their totals, already ordered by the same digest used
/// when creating the group. Keep one digest per group, never raw requests.
#[derive(Default)]
pub(crate) struct Membership {
    pending: BTreeMap<GroupKey, (u64, Sha256)>,
}

impl Membership {
    pub(crate) fn accept(&mut self, entry: &Entry) -> Result<()> {
        if entry.rank != super::RANK {
            return Ok(());
        }
        match &entry.metric {
            Metric::Retired(marker) => {
                let Some(id) = &marker.rollup else {
                    return Ok(());
                };
                let key = GroupKey {
                    node: entry.node.clone(),
                    app: marker.app.clone(),
                    day: marker.day,
                    source: marker.channel.marker_origin().to_owned(),
                    id: id.clone(),
                };
                let (count, hash) = self.pending.entry(key).or_default();
                *count += 1;
                hash.update(&marker.id);
            }
            Metric::Usage(usage) => {
                let mut row = usage.clone();
                let id = std::mem::take(&mut row.id);
                let key = GroupKey {
                    node: entry.node.clone(),
                    app: row.app.clone(),
                    day: row.at,
                    source: row.source.clone(),
                    id: id.clone(),
                };
                let (count, hash) = self.pending.remove(&key).context("missing daily markers")?;
                ensure!(
                    count == row.requests && identity(hash, &row)? == id,
                    "daily total does not match its retired events"
                );
            }
            _ => anyhow::bail!("unexpected retained metric"),
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<()> {
        ensure!(self.pending.is_empty(), "missing retained daily total");
        Ok(())
    }
}

impl Groups {
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn add(&mut self, row: &Usage, channel: Channel, marker: &str) -> Result<usize> {
        let mut base = row.clone();
        base.at = row.at / DAY * DAY;
        base.end = Some(base.at + DAY);
        base.id.clear();
        base.source = channel.marker_origin().into();
        base.input = 0;
        base.output = 0;
        base.cache_read = 0;
        base.cache_write = 0;
        base.cost_usd = None;
        base.requests = 0;
        base.revision = 0;
        base.quote = None;
        base.first_token_ms = None;
        base.latency_ms = None;
        base.avg_latency_ms = None;
        let success = row.success_count.or_else(|| {
            row.status_code
                .map(|code| u64::from((200..300).contains(&code)))
        });
        base.success_count = success.map(|_| 0);
        base.status_code = None;
        if let Some(meta) = &mut base.metadata {
            meta.request_id = None;
        }
        let key = serde_json::to_vec(&base)?;
        let index = *self.index.entry(key).or_insert_with(|| {
            let index = self.groups.len();
            self.groups.push(Group {
                template: base,
                total: Total::default(),
                hash: Sha256::new(),
            });
            index
        });
        let g = &mut self.groups[index];
        g.hash.update(marker);
        g.total.add(row)?;
        if let (Some(sum), Some(n)) = (&mut g.template.success_count, success) {
            *sum = sum.checked_add(n).context("success count overflow")?;
        }
        Ok(index)
    }

    pub fn finish(self, node: &str) -> Result<Vec<Entry>> {
        self.groups
            .into_iter()
            .map(|g| {
                let mut row = g.template;
                let totals = g.total.value();
                for (key, field) in [
                    ("requests", &mut row.requests),
                    ("input", &mut row.input),
                    ("output", &mut row.output),
                    ("cache_read", &mut row.cache_read),
                    ("cache_write", &mut row.cache_write),
                ] {
                    *field = totals[key].as_u64().context("invalid daily count")?;
                }
                if row.cost_kind != CostKind::Unknown {
                    row.cost_usd = Some(
                        totals["cost_usd"]
                            .as_str()
                            .context("invalid daily amount")?
                            .to_owned(),
                    );
                }
                row.id = identity(g.hash, &row)?;
                let entry = Entry {
                    node: node.into(),
                    rank: super::RANK,
                    native_history: false,
                    metric: Metric::Usage(Box::new(row)),
                };
                entry.validate()?;
                Ok(entry)
            })
            .collect()
    }
}
