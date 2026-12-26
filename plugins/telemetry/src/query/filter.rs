use crate::ledger::{Entry, Metric};
pub use agentdrome_metrics::query_schema as schema;
use agentdrome_metrics::text;
use anyhow::{Result, ensure};
use rusqlite::{Connection, ToSql};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Channel {
    #[default]
    Sessions,
    Gateway,
}

pub(super) enum Scan {
    All,
    Latest,
    Page,
}

impl Channel {
    // Gateway measurements remain visible inside compacted days. Never add
    // them to a local-session total, even if their token signatures match.
    fn relation(self) -> &'static str {
        match self {
            Self::Sessions => "reported WHERE origin <> 'gateway'",
            Self::Gateway => "entries WHERE origin = 'gateway'",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    node: String,
    app: String,
    account_ref: String,
    alias: String,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Detail,
    Daily,
}

#[derive(Clone, Deserialize, Default)]
#[serde(default)]
pub struct Filter {
    pub(super) channel: Channel,
    pub(super) kind: Option<Kind>,
    pub(super) node: Option<String>,
    pub(super) app: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    provider: Option<String>,
    provider_ref: Option<String>,
    unbound_provider: Option<String>,
    model: Option<String>,
    source: Option<String>,
    instance: Option<String>,
    account_ref: Option<String>,
    account_map: Vec<Mapping>,
    account_alias: Option<String>,
    tier: Option<String>,
    effort: Option<String>,
    pub(super) status: Option<String>,
    target_id: Option<String>,
    pub(super) limit: Option<usize>,
    pub(super) offset: usize,
}

impl Filter {
    pub(super) fn bounds(&self) -> Result<(i64, i64)> {
        let from = self.from.unwrap_or(0);
        let to = self.to.unwrap_or(i64::MAX);
        ensure!(from >= 0 && to > from, "invalid query window");
        ensure!(self.account_map.len() <= 256, "too many mappings");
        let mut seen = BTreeSet::new();
        for m in &self.account_map {
            for field in [&m.node, &m.app, &m.account_ref, &m.alias] {
                text(field)?;
            }
            ensure!(
                seen.insert((&m.node, &m.app, &m.account_ref)),
                "duplicate account mapping"
            );
        }
        if let Some(alias) = &self.account_alias {
            ensure!(
                self.account_map.iter().any(|m| &m.alias == alias),
                "unmapped account alias"
            );
        }
        if let Some(account) = &self.account_ref {
            text(account)?;
            ensure!(
                self.node.is_some() && self.app.is_some(),
                "account_ref requires node and app"
            );
        }
        if let Some(id) = &self.provider_ref {
            text(id)?;
            ensure!(
                self.unbound_provider.is_none(),
                "conflicting provider scopes"
            );
            let (Some(node), Some(app)) = (&self.node, &self.app) else {
                anyhow::bail!("provider_ref requires node and app");
            };
            text(node)?;
            text(app)?;
        }
        if let Some(raw) = &self.unbound_provider {
            text(raw)?;
        }
        Ok((from, to))
    }
    pub(super) fn alias(&self, entry: &Entry) -> Option<&str> {
        let (_, _, app, _) = entry.key();
        let account = match &entry.metric {
            Metric::Usage(u) => u.metadata.as_ref()?.account_ref.as_deref()?,
            Metric::Quota(q) => q.target.as_ref()?.account_ref.as_deref()?,
            Metric::Retired(_) => return None,
        };
        self.account_map
            .iter()
            .find(|m| m.node == entry.node && m.app == app && m.account_ref == account)
            .map(|m| m.alias.as_str())
    }
    pub(super) fn page_size(&self) -> Result<usize> {
        let limit = self.limit.unwrap_or(100);
        ensure!((1..=500).contains(&limit), "limit must be 1..500");
        Ok(limit)
    }

    /// Push all selection before pagination. SQLite can skip non-matching
    /// bodies and early pages without deserializing every preceding record.
    pub(super) fn visit<'a>(
        &'a self,
        db: &Connection,
        channel: Channel,
        quota: bool,
        scan: Scan,
        mut visit: impl FnMut(Entry, usize) -> Result<bool>,
    ) -> Result<()> {
        let (from, to) = self.bounds()?;
        let relation = if quota {
            "entries WHERE kind='quota'"
        } else {
            channel.relation()
        };
        let mut sql = format!(
            "SELECT body FROM {relation} AND at>=? AND at<? AND (until IS NULL OR until<=?)"
        );
        let mut args: Vec<&dyn ToSql> = vec![&from, &to, &to];
        let aliases = self
            .account_alias
            .as_ref()
            .map(|_| serde_json::to_string(&self.account_map))
            .transpose()?;
        let mut bind = |clause: &str, value: &'a Option<String>| {
            if let Some(v) = value {
                sql.push_str(" AND ");
                sql.push_str(clause);
                args.push(v);
            }
        };
        bind("node=?", &self.node);
        bind("app=?", &self.app);
        if quota {
            ensure!(
                self.provider_ref.is_none() && self.unbound_provider.is_none(),
                "provider ownership filters require usage records"
            );
            bind("json_extract(body,'$.metric.quota.status')=?", &self.status);
            bind(
                "json_extract(body,'$.metric.quota.target_v2.id')=?",
                &self.target_id,
            );
            bind(
                "json_extract(body,'$.metric.quota.target_v2.account_ref')=?",
                &self.account_ref,
            );
            bind(
                "? IN (provider,json_extract(body,'$.metric.quota.target_v2.provider_ref'))",
                &self.provider,
            );
        } else {
            bind("model=?", &self.model);
            // Filter the chosen reporting view. Filtering the raw entries
            // first could revive a session already covered by a legacy proxy.
            bind("json_extract(body,'$.metric.usage.source')=?", &self.source);
            bind("json_extract(body,'$.metric.usage.tier')=?", &self.tier);
            bind("json_extract(body,'$.metric.usage.effort')=?", &self.effort);
            bind(
                "json_extract(body,'$.metric.usage.metadata_v2.instance')=?",
                &self.instance,
            );
            bind(
                "json_extract(body,'$.metric.usage.metadata_v2.outcome')=?",
                &self.status,
            );
            bind(
                "json_extract(body,'$.metric.usage.metadata_v2.account_ref')=?",
                &self.account_ref,
            );
            bind(
                "? IN (provider,json_extract(body,'$.metric.usage.metadata_v2.provider_ref'))",
                &self.provider,
            );
            // A ranking's ownership key narrows the user's broad provider
            // selection. Apply both before ordering or paging the result.
            bind(
                "json_extract(body,'$.metric.usage.metadata_v2.provider_ref')=?",
                &self.provider_ref,
            );
            bind(
                "provider=? AND json_extract(body,'$.metric.usage.metadata_v2.provider_ref') IS NULL",
                &self.unbound_provider,
            );
        }
        if let (Some(alias), Some(map)) = (&self.account_alias, &aliases) {
            let identity = if quota {
                "quota.target_v2"
            } else {
                "usage.metadata_v2"
            };
            sql.push_str(&format!(" AND EXISTS (SELECT 1 FROM json_each(?) AS m
                WHERE json_extract(m.value,'$.node')=node AND json_extract(m.value,'$.app')=app
                AND json_extract(m.value,'$.account_ref')=json_extract(body,'$.metric.{identity}.account_ref')
                AND json_extract(m.value,'$.alias')=?)"));
            args.push(map);
            args.push(alias);
        }
        if !quota {
            sql.push_str(" AND kind='usage'");
            match self.kind {
                Some(Kind::Detail) => sql.push_str(" AND until IS NULL"),
                Some(Kind::Daily) => sql.push_str(" AND until IS NOT NULL"),
                None => {}
            }
        }
        if !matches!(scan, Scan::All) {
            sql.push_str(" ORDER BY at DESC,node,app,id");
            if quota {
                sql.push_str(" DESC");
            }
        }
        let limit;
        if matches!(scan, Scan::Page) {
            limit = self.page_size()? + 1;
            sql.push_str(" LIMIT ? OFFSET ?");
            args.extend_from_slice(&[&limit, &self.offset]);
        }
        let mut query = db.prepare(&sql)?;
        let mut rows = query.query(&args[..])?;
        while let Some(row) = rows.next()? {
            let body = row.get_ref(0)?.as_str()?;
            if !visit(serde_json::from_str(body)?, body.len())? {
                break;
            }
        }
        Ok(())
    }
}
