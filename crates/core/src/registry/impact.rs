//! Compare two immutable registry views, including mandatory downstream
//! dependencies. A preview cannot register a lifecycle observer, borrow a
//! lease, start an executable, or resume an operation. Existing admission
//! and file checks remain the responsibility of the reviewed command.
mod candidate;
mod focus;
mod report;
#[cfg(test)]
mod tests;
mod trace;

use super::{Plugin, Registry, bad};
use crate::{Grants, internal_error, policy::Scope};
use agentdrome_contracts::{Binding, Invoke, Outcome};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
enum Focus<'a> {
    All,
    Application(&'a str),
    Instance(&'a str, &'a str),
}

impl Registry {
    fn impact(&self, next: &Self, grants: &Grants, node: &str, focus: Focus<'_>) -> Outcome<Value> {
        use sha2::{Digest, Sha256};
        // The wire view is deliberately bounded. Its digest still binds the
        // original settings, including off-screen grants and binding rows.
        let digest = Sha256::digest(serde_json::to_vec(&self.config).map_err(internal_error)?);
        let mut report = report::Report::default();
        let projection = focus::Projection::new(self, next, focus, &mut report);
        let mut budget = trace::Budget::default();
        'targets: for (app, instance) in &projection.targets {
            for name in &projection.roots {
                let Some(scope) = projection.scope(self, name, app, instance) else {
                    continue;
                };
                let address = trace::Address {
                    app,
                    instance,
                    name,
                };
                let Some(before) = address.walk(self, grants, &mut budget) else {
                    report.limit();
                    break 'targets;
                };
                let Some(after) = address.walk(next, grants, &mut budget) else {
                    report.limit();
                    break 'targets;
                };
                report.compare(address, scope, before, after);
            }
        }
        Ok(report.finish(node, hex::encode(digest)))
    }

    /// A managed handoff owns the whole selected application. Suppress the
    /// names and instances of unrelated applications even when a shared
    /// source remains enabled after this transfer.
    pub(crate) fn transfer_impact(
        &self,
        next: &Self,
        grants: &Grants,
        node: &str,
        app: Option<&str>,
    ) -> Outcome<Value> {
        self.impact(
            next,
            grants,
            node,
            app.map_or(Focus::All, Focus::Application),
        )
    }
}
