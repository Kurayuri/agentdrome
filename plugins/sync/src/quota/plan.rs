//! Only the public binding evidence goes into the review. Never copy unknown
//! catalog fields, credentials, upstream error text, or deployment paths.
use super::*;
use agentdrome_metrics::TargetRef;
use anyhow::Context as _;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Serialize)]
pub(super) struct Target {
    #[serde(flatten)]
    pub reference: TargetRef,
    pub kind: String,
    pub available: bool,
    pub status: String,
    pub retry_at: Option<i64>,
    pub staged: bool,
    network: bool,
}

pub(super) fn known_status(status: &str) -> bool {
    matches!(
        status,
        "ok" | "binding_missing"
            | "binding_changed"
            | "auth_expired"
            | "unsupported"
            | "unavailable"
            | "rate_limited"
            | "timeout"
            | "hub_only"
            | "unverified"
            | "invalid_response"
            | "upstream_error"
    )
}

impl Target {
    pub fn lane(&self) -> String {
        format!(
            "quota:{:x}",
            Sha256::digest(self.input().to_string().as_bytes())
        )
    }
    pub fn query(&self) -> bool {
        self.available && self.retry_at.is_none() && !self.staged
    }
    pub fn input(&self) -> Value {
        json!({"id":self.reference.id,"revision":self.reference.revision})
    }
    pub fn result(&self, status: &str) -> Value {
        let mut value = self.input();
        value["status"] = json!(status);
        value
    }
}

pub(super) fn select(queue: &Queue, call: &Call, catalog: Value, now: i64) -> Result<Vec<Target>> {
    let directory = catalog["targets"]
        .as_array()
        .context("invalid target directory")?;
    let requested = call.input["targets"].as_array().context("select targets")?;
    ensure!(
        (1..=16).contains(&requested.len()),
        "expected between 1 and 16 targets"
    );
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for request in requested {
        let id = request["id"].as_str().context("target is missing")?;
        ensure!(seen.insert(id), "target selected more than once");
        let mut matches = directory.iter().filter(|t| t["id"] == id);
        let item = matches.next().context("target is unavailable")?;
        ensure!(
            matches.next().is_none()
                && item["app"] == call.app
                && item["node"] == call.node
                && item["revision"] == request["revision"],
            "binding changed; reselect the target"
        );
        let reference: TargetRef = serde_json::from_value(json!({
            "id":id,"revision":item["revision"],"account_ref":item["account_ref"],
            "provider_ref":item["provider_ref"],"plan":item["plan"],"pool_ref":item["pool_ref"]
        }))?;
        reference.validate()?;
        let kind = item["kind"].as_str().context("missing target kind")?;
        let status = item["status"].as_str().context("missing target status")?;
        let available = item["available"]
            .as_bool()
            .context("missing availability")?;
        ensure!(
            matches!(kind, "native" | "balance")
                && if available {
                    status == "ready"
                } else {
                    status != "ok" && known_status(status)
                },
            "invalid catalog target"
        );
        let mut target = Target {
            reference,
            kind: kind.into(),
            available,
            status: status.into(),
            retry_at: None,
            staged: false,
            network: false,
        };
        let lane = target.lane();
        target.staged = queue.state(&lane)?.1.is_some();
        target.retry_at = queue.backoff(&lane, now)?;
        target.network = target.query();
        targets.push(target);
    }
    Ok(targets)
}
