//! Local-only directory information is separated from the claims that can be
//! attached to an event. Do not ask today's account catalog who was logged in.
use agentdrome_metrics::{Evidence, Usage};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf};

#[derive(Deserialize)]
struct Binding {
    since: i64,
    config_revision: String,
    account_ref: String,
    instance_ref: Option<String>,
    provider_ref: Option<String>,
    provider_revision: Option<u64>,
    alias: Option<String>,
    evidence: Evidence,
}

#[derive(Deserialize)]
pub struct Source {
    pub root: PathBuf,
    source_ref: Option<String>,
    instance: Option<String>,
    bindings: Vec<Binding>,
}

fn reference(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
}

impl Source {
    pub fn default_home(app: &str, root: PathBuf) -> Self {
        Self {
            root,
            source_ref: Some(format!("{app}:default")),
            instance: None,
            bindings: Vec::new(),
        }
    }

    fn valid(&self) -> bool {
        self.root.is_absolute()
            && self.source_ref.as_deref().is_none_or(reference)
            && self.instance.as_deref().is_none_or(reference)
            && self.bindings.iter().all(|b| {
                b.since >= 0
                    && b.evidence == Evidence::Selected
                    && reference(&b.config_revision)
                    && reference(&b.account_ref)
                    && b.provider_ref.as_deref().is_none_or(reference)
                    && b.provider_ref.is_some() == b.provider_revision.is_some()
                    && b.instance_ref.as_deref().is_none_or(|id| {
                        b.since > 0
                            && self.instance.as_deref() == Some("managed_cli")
                            && b.provider_ref.is_none()
                            && b.alias.is_none()
                            && uuid::Uuid::try_parse(id)
                                .is_ok_and(|value| !value.is_nil() && value.to_string() == id)
                    })
                    && b.alias.as_deref().is_none_or(reference)
                    && b.alias.is_some() == self.instance.is_none()
            })
    }

    /// A native profile can be reused by more than one provider. Keep their
    /// common account and withhold any provider/revision we cannot distinguish.
    pub fn attribute(&self, row: &mut Usage, alias: Option<&str>, started: i64) {
        let meta = row.metadata.get_or_insert_default();
        meta.source_ref.clone_from(&self.source_ref);
        meta.instance.clone_from(&self.instance);
        let at = if started > 0 {
            started.min(row.at)
        } else {
            row.at
        };
        let mut possible = self.bindings.iter().filter(|b| {
            b.since <= at
                && match b.alias.as_deref() {
                    Some(expected) => Some(expected) == alias,
                    None => !alias.is_some_and(|a| a.starts_with("agentdrome_")),
                }
        });
        let Some(first) = possible.next() else { return };
        let (mut provider, mut revision, mut config) = (
            first.provider_ref.as_ref(),
            first.provider_revision,
            Some(&first.config_revision),
        );
        for other in possible {
            if first.account_ref != other.account_ref {
                return;
            }
            if provider != other.provider_ref.as_ref() {
                provider = None;
            }
            if revision != other.provider_revision {
                revision = None;
            }
            config = None;
        }
        // Even a dedicated AGY home can share a system keyring. A selection
        // should never turn into a verified identity merely by being scanned.
        meta.evidence = Evidence::Selected;
        meta.account_ref = Some(first.account_ref.clone());
        meta.config_revision = config.cloned();
        // Account homes can be reused across instances. Require one explicit
        // selection before the session (timestamps have second precision).
        // A later launch up to the event could have resumed the same thread.
        // Do not project the most recent choice onto earlier or shared rows.
        if let Some(id) = &first.instance_ref
            && first.since < at
            && self
                .bindings
                .iter()
                .filter(|b| b.since <= row.at)
                .all(|b| b.account_ref == first.account_ref && b.instance_ref.as_ref() == Some(id))
        {
            meta.instance = Some(id.clone());
        }
        if let Some(id) = provider {
            meta.provider_ref = Some(id.clone());
            meta.provider_revision = revision.map(|r| r.to_string());
            row.provider.clone_from(id);
        }
    }
}

#[derive(Deserialize)]
struct Reply {
    roots: Vec<PathBuf>,
    schema: Option<u64>,
    #[serde(default)]
    sources: Vec<Source>,
    #[serde(default)]
    default_bindings: Vec<Binding>,
    #[serde(default)]
    deferred: usize,
}

pub struct Discovery {
    pub homes: Vec<Source>,
    pub deferred: usize,
    pub coverage: &'static str,
}

impl Discovery {
    pub fn from_reply(app: &str, base: PathBuf, reply: Value) -> Result<Self> {
        let reply: Reply = serde_json::from_value(reply)?;
        let mut default = Source::default_home(app, base);
        let mut homes = match reply.schema {
            // The original adapter supplied only roots. Their names are
            // opaque to the collector. Do not infer identities by filename.
            None | Some(1) => reply
                .roots
                .into_iter()
                .map(|root| Source {
                    root,
                    source_ref: None,
                    instance: None,
                    bindings: Vec::new(),
                })
                .collect(),
            Some(2) => {
                default.bindings = reply.default_bindings;
                ensure!(
                    reply.sources.iter().map(|s| &s.root).eq(&reply.roots),
                    "source descriptors and roots disagree"
                );
                reply.sources
            }
            _ => anyhow::bail!("incompatible transcript descriptor"),
        };
        homes.insert(0, default);
        ensure!(homes.iter().all(Source::valid), "invalid source descriptor");
        let coverage = match reply.schema {
            Some(2) if reply.deferred == 0 => "complete",
            Some(2) => "partial",
            _ => "roots_only",
        };
        Ok(Self {
            homes,
            deferred: reply.deferred,
            coverage,
        })
    }
}

/// Register all copies before choosing whose profile to associate. Ambiguous
/// copies remain one event with no speculative account assignment.
#[derive(Default)]
pub struct Origins<'a>(HashMap<String, Vec<(&'a Source, usize)>>);

impl<'a> Origins<'a> {
    pub fn register(&mut self, key: &str, source: &'a Source) {
        self.register_page(key, source, 1);
    }

    pub fn register_page(&mut self, key: &str, source: &'a Source, count: usize) {
        self.0
            .entry(key.to_owned())
            .or_default()
            .push((source, count));
    }

    pub fn get(&self, key: &str) -> Option<&Source> {
        self.at(key, 0)
    }

    /// An older copy cannot make a later append ambiguous. Rows present
    /// in two distinct profiles still carry no inferred account.
    pub fn at(&self, key: &str, position: usize) -> Option<&Source> {
        let mut matches = self
            .0
            .get(key)?
            .iter()
            .filter(|(_, count)| *count > position)
            .map(|(source, _)| *source);
        let first = matches.next()?;
        matches
            .all(|source| std::ptr::eq(first, source))
            .then_some(first)
    }
}

#[cfg(test)]
mod tests;
