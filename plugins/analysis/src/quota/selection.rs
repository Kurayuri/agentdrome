//! Keep all observations for a target until its binding intervals are known.
//! Filtering by account too early can make an old binding appear active again.
use agentdrome_metrics::{Observation, text};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct Selection {
    account_ref: Option<String>,
    account_alias: Option<String>,
    provider: Option<String>,
    status: Option<String>,
}

impl Selection {
    pub fn split(query: &Value) -> Result<(Self, Value)> {
        let selection = Self::deserialize(query)?;
        if let Some(account) = &selection.account_ref {
            text(account)?;
            ensure!(
                query["node"].is_string() && query["app"].is_string(),
                "account_ref requires node and app"
            );
        }
        if let Some(alias) = &selection.account_alias {
            ensure!(
                query["account_map"]
                    .as_array()
                    .is_some_and(|map| map.iter().any(|m| m["alias"] == *alias)),
                "unmapped account alias"
            );
        }
        // Keep the account map so the ledger still checks every scoped
        // mapping and decorates observations with the resolved alias.
        let mut scan = query.clone();
        let fields = scan.as_object_mut().context("expected quota filters")?;
        for field in ["account_ref", "account_alias", "provider", "status"] {
            fields.remove(field);
        }
        Ok((selection, scan))
    }

    pub fn matches(&self, q: &Observation, alias: Option<&str>) -> bool {
        let target = q.target.as_ref();
        self.account_ref
            .as_ref()
            .is_none_or(|account| target.and_then(|t| t.account_ref.as_ref()) == Some(account))
            && self
                .account_alias
                .as_deref()
                .is_none_or(|a| alias == Some(a))
            && self.provider.as_ref().is_none_or(|p| {
                q.provider == *p || target.and_then(|t| t.provider_ref.as_ref()) == Some(p)
            })
    }

    pub fn includes_status(&self, status: &str) -> bool {
        self.status.as_deref().is_none_or(|s| s == status)
    }
}
