//! Bounded review pages over the same merge performed for an approved import.
//! Source indexes refer to the submitted array even when priority changes order.
use super::{Snapshot, audit::evidence, rows::Imported};
use crate::{
    ledger::{Entry, Metric, Report},
    query::Total,
};
use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Review {
    #[default]
    Changes,
    Conflicts,
    Duplicates,
    All,
}

pub(super) struct Page {
    offset: usize,
    limit: usize,
    total: usize,
    items: Vec<Value>,
}

impl Page {
    pub fn new(offset: usize, limit: usize) -> Self {
        Self {
            offset,
            limit,
            total: 0,
            items: Vec::new(),
        }
    }

    fn push(&mut self, render: impl FnOnce() -> Value) {
        if self.total >= self.offset && self.items.len() < self.limit {
            self.items.push(render());
        }
        self.total += 1;
    }

    pub fn into_value(self) -> Value {
        let end = self.offset.saturating_add(self.items.len());
        let more = end < self.total;
        json!({"items":self.items,"total":self.total,"has_more":more,"next_offset":more.then_some(end)})
    }
}

pub(super) struct ReviewPages {
    pub decisions: Page,
    pub mappings: Page,
    pub review: Review,
}

impl ReviewPages {
    fn record(
        &mut self,
        index: usize,
        row: usize,
        action: &str,
        incoming: &Entry,
        prior: Option<&Entry>,
    ) {
        let show = match self.review {
            Review::Changes => matches!(action, "conflict" | "updated"),
            Review::Conflicts => action == "conflict",
            Review::Duplicates => action == "duplicate",
            Review::All => true,
        };
        if !show {
            return;
        }
        self.decisions.push(|| {
            let reason = match action {
                "updated" => "higher_priority",
                "duplicate" if prior.is_some_and(|p| matches!(p.metric, Metric::Retired(_))) => {
                    "retired"
                }
                "duplicate" => "same_value",
                "conflict" if prior.is_some_and(|p| p.rank == incoming.rank) => {
                    "same_priority_disagreement"
                }
                "conflict" => "lower_priority_disagreement",
                _ => "new_key",
            };
            let mut candidate = evidence(incoming);
            let mut previous = prior.map(evidence).unwrap_or_default();
            // Show a differing window even when the first one happens to match.
            if let Metric::Quota(q) = &incoming.metric
                && let Some(Metric::Quota(p)) = prior.map(|entry| &entry.metric)
                && let Some(key) = q
                    .metrics
                    .iter()
                    .chain(&p.metrics)
                    .map(|m| &m.key)
                    .find(|key| {
                        q.metrics.iter().find(|m| &m.key == *key)
                            != p.metrics.iter().find(|m| &m.key == *key)
                    })
            {
                candidate["sample"] = json!(q.metrics.iter().find(|m| &m.key == key));
                previous["sample"] = json!(p.metrics.iter().find(|m| &m.key == key));
            }
            let changed: Vec<_> = candidate
                .as_object()
                .into_iter()
                .flat_map(|fields| fields.iter())
                .filter(|(key, value)| prior.is_some() && previous.get(*key) != Some(*value))
                .map(|(key, _)| key)
                .collect();
            json!({"source_index":index,"row":row,"action":action,"reason":reason,
                "incoming":candidate,"prior":previous,"changed_fields":changed})
        });
    }
}

#[derive(Default)]
struct Scope {
    rows: usize,
    first_at: i64,
    last_at: i64,
    sample_id: String,
    days: usize,
    observations: usize,
}

impl Scope {
    fn add(&mut self, entry: &Entry) {
        let at = match &entry.metric {
            Metric::Usage(u) => {
                self.days += usize::from(u.end.is_some());
                u.at
            }
            Metric::Retired(_) => unreachable!("imports cannot contain retention markers"),
            Metric::Quota(q) => {
                self.observations += 1;
                q.at
            }
        };
        if self.rows == 0 {
            self.sample_id = crate::ledger::public_id(entry.key().3);
            self.first_at = at;
        }
        self.first_at = self.first_at.min(at);
        self.last_at = self.last_at.max(at);
        self.rows += 1;
    }
}

#[derive(Default)]
pub(super) struct Check {
    rows: usize,
    observations: usize,
    totals: Total,
    report: Report,
    hash: Sha256,
    boundaries: BTreeMap<&'static str, usize>,
    scopes: BTreeMap<(Option<String>, String, String), Scope>,
}

impl Check {
    pub fn merge(
        &mut self,
        db: &Connection,
        index: usize,
        row: Imported,
        pages: &mut ReviewPages,
    ) -> Result<()> {
        let entry = row.entry;
        match &entry.metric {
            Metric::Usage(u) => self.totals.add(u)?,
            Metric::Quota(_) => self.observations += 1,
            Metric::Retired(_) => anyhow::bail!("invalid imported marker"),
        }
        self.rows += 1;
        if let Some(kind) = row.boundary {
            *self.boundaries.entry(kind).or_default() += 1;
        }
        self.hash.update(serde_json::to_vec(&(
            &entry,
            &row.source_node,
            row.boundary,
        ))?);
        let (node, _, app, _) = entry.key();
        self.scopes
            .entry((row.source_node, node.to_owned(), app.to_owned()))
            .or_default()
            .add(&entry);
        let previous = (self.report.updated, self.report.conflicts);
        let prior = self.report.merge(db, &entry)?;
        let action = if prior.is_none() {
            "inserted"
        } else if previous.0 != self.report.updated {
            "updated"
        } else if previous.1 != self.report.conflicts {
            "conflict"
        } else {
            "duplicate"
        };
        pages.record(index, self.rows, action, &entry, prior.as_ref());
        super::verify::remember(
            db,
            entry,
            prior.as_ref(),
            matches!(action, "inserted" | "updated"),
        )?;
        Ok(())
    }

    pub fn finish(self, snapshot: &Snapshot, report: &mut Report, mappings: &mut Page) -> Value {
        report.inserted += self.report.inserted;
        report.updated += self.report.updated;
        report.duplicates += self.report.duplicates;
        report.retired += self.report.retired;
        report.coverage_changed |= self.report.coverage_changed;
        report.conflicts += self.report.conflicts;
        let source = &snapshot.source;
        let mut unused: BTreeSet<_> = source.node_map.keys().collect();
        for ((original, target, app), scope) in self.scopes {
            let mode = if let Some(id) = &original {
                unused.remove(id);
                if source.node_map.contains_key(id) {
                    "node_map"
                } else {
                    "preserved"
                }
            } else if source.node.is_some() {
                "node"
            } else {
                "host"
            };
            mappings.push(|| json!({
                "source_index":snapshot.index,"mode":mode,"source_node":original,"node":target,"app":app,
                "rows":scope.rows,"days":scope.days,"observations":scope.observations,
                "first_at":scope.first_at,"last_at":scope.last_at,"sample_id":scope.sample_id
            }));
        }
        for key in &unused {
            mappings.push(|| {
                json!({"source_index":snapshot.index,"mode":"unused","rows":0,
                "source_node":key,"node":source.node_map[*key]})
            });
        }
        let kind = match snapshot.rank {
            3 => "server",
            2 if snapshot.tables.contains("quota_observations") => "client_quota",
            2 => "client",
            _ => "cc_switch",
        };
        json!({"source_index":snapshot.index,"type":kind,"rank":snapshot.rank,
            "snapshot_revision":format!("{:x}",self.hash.finalize()),
            "utc_offset_minutes":source.utc_offset_minutes,"day_boundaries":self.boundaries,
            "rows":self.rows,"observations":self.observations,"usage":self.totals.value(),
            "unused_node_mappings":unused.len(),"outcomes":self.report})
    }
}
