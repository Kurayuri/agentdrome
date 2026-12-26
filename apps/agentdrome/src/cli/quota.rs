//! Explicit target references are copied from quota.targets. Neither a preview
//! nor an apply resolves a name again to pick a newer or different binding.
use crate::client::Client;
use agentdrome_contracts::{Invoke, valid_id};
use anyhow::{Result, ensure};
use clap::Subcommand;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::HashSet, str::FromStr};

#[derive(Clone, Debug, Serialize)]
pub(super) struct Target {
    id: String,
    revision: String,
}

impl FromStr for Target {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let Some((id, revision)) = text.rsplit_once('@') else {
            return Err("Copy ID@REVISION from quota targets --app APP");
        };
        if [id, revision].iter().any(|s| {
            s.is_empty() || s.len() > 256 || s.trim() != *s || s.chars().any(char::is_control)
        }) {
            return Err("Expected a non-empty target ID and revision");
        }
        Ok(Self {
            id: id.into(),
            revision: revision.into(),
        })
    }
}

#[derive(Subcommand)]
pub(super) enum Quota {
    /// Discover exact targets and availability. Does not query upstream quotas
    Targets {
        #[arg(long)]
        app: String,
    },
    /// Query one target without writing history. Preview unless --apply is set
    Query {
        #[arg(long)]
        app: String,
        #[arg(long, value_name = "ID@REVISION")]
        target: Target,
        #[arg(long)]
        apply: bool,
    },
    /// Refresh and record up to 16 explicit targets of the same application
    Refresh {
        #[arg(long)]
        app: String,
        /// Repeat for each target. The command previews unless --apply is set
        #[arg(long = "target", value_name = "ID@REVISION", required = true)]
        targets: Vec<Target>,
        #[arg(long)]
        apply: bool,
    },
    /// Read the latest result and most recent successful sample per binding
    Status {
        /// Source node in the ledger. --node selects the host serving the request
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        app: Option<String>,
        /// Account ID is scoped to its issuing node and application
        #[arg(long, requires_all = ["source", "app"])]
        account_ref: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        target_id: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        offset: Option<usize>,
    },
}

impl Quota {
    fn request(self) -> Result<(Invoke, bool)> {
        let (app, capability, input, apply) = match self {
            Self::Targets { app } => (app, "quota.targets", json!({}), false),
            Self::Query { app, target, apply } => (app, "quota.query", json!(target), apply),
            Self::Refresh {
                app,
                targets,
                apply,
            } => {
                ensure!((1..=16).contains(&targets.len()), "Select 1 to 16 targets");
                let mut ids = HashSet::new();
                ensure!(
                    targets.iter().all(|t| ids.insert(&t.id)),
                    "Duplicate target ID"
                );
                (
                    app,
                    "telemetry.quota_refresh",
                    json!({"targets":targets}),
                    apply,
                )
            }
            Self::Status {
                source,
                app,
                account_ref,
                provider,
                target_id,
                status,
                limit,
                offset,
            } => {
                let mut input = json!({"node":source,"app":app,"account_ref":account_ref,"provider":provider,
                    "target_id":target_id,"status":status,"limit":limit,"offset":offset});
                input.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                return Ok((Invoke::new("telemetry.quota_status", input), false));
            }
        };
        ensure!(valid_id(&app), "Specify an application ID");
        Ok((Invoke::new(capability, input).app(app), apply))
    }

    pub(super) async fn run(self, client: &Client, node: &str) -> Result<Value> {
        let (req, apply) = self.request()?;
        client.action(req, node, apply).await
    }
}

// A valid receipt can report a failed lookup. Preserve the body on stdout and
// signal an incomplete result to callers without ever resending the action.
pub(super) fn incomplete(result: &Value) -> bool {
    if let Some(rows) = result["results"].as_array() {
        rows.is_empty()
            || rows
                .iter()
                .any(|row| row["status"] != "ok" && row["status"] != "replayed")
    } else {
        result["status"] != "ok"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_revisions_are_mandatory_and_batches_are_bounded() {
        for text in ["current", "@v", "a@", "a@ v", "a@v\n"] {
            assert!(text.parse::<Target>().is_err());
        }
        let make = |targets| {
            Quota::Refresh {
                app: "demo".into(),
                targets,
                apply: false,
            }
            .request()
        };
        let first: Target = "provider:p@v1".parse().unwrap();
        assert!(make(vec![]).is_err());
        assert!(make(vec![first.clone(), "provider:p@v2".parse().unwrap()]).is_err());
        assert!(
            make(
                (0..17)
                    .map(|i| format!("p{i}@v").parse().unwrap())
                    .collect()
            )
            .is_err()
        );
        let (request, apply) = make(vec![first, "native:current@v2".parse().unwrap()]).unwrap();
        assert!(!apply);
        assert_eq!(request.app, "demo");
        assert_eq!(
            request.input,
            json!({"targets":[{"id":"provider:p","revision":"v1"},
            {"id":"native:current","revision":"v2"}]})
        );
    }

    #[test]
    fn partial_and_unsuccessful_results_are_not_reported_as_success() {
        assert!(incomplete(&json!({"status":"auth_expired"})));
        assert!(incomplete(
            &json!({"results":[{"status":"ok"},{"status":"timeout"}]})
        ));
        assert!(!incomplete(&json!({"results":[{"status":"ok"}]})));
        assert!(!incomplete(&json!({"results":[{"status":"replayed"}]})));
    }
}
