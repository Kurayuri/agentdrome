//! This console's view of its paired nodes, using existing authorized reads.
//! Cache only a fixed set of status fields. Never retain a raw plugin response,
//! command, credential, client path, or an action that could be replayed.
mod public;
pub(crate) mod service;

use crate::host::{App, invalid};
use agentdrome_contracts::{
    Effect, Fault, Invoke, Node, Outcome, Role, Snapshot, Visibility, now, valid_id,
};
use agentdrome_transport::Request;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::{
    sync::Mutex,
    time::{Instant, timeout, timeout_at},
};

const KEY: &str = "fleet.observations.v1";
const MAX_READS: usize = 64;

#[derive(Default)]
pub struct Fleet {
    // A read can span several peers. Keep a slower query from overwriting a
    // newer observation and bound the number of simultaneous plugin processes.
    gate: Mutex<()>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Runtime,
    Account,
}

impl Kind {
    fn capability(self) -> &'static str {
        match self {
            Self::Runtime => "runtime.status",
            Self::Account => "account.status",
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Target {
    app: String,
    instance: String,
    kind: Kind,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    app: String,
    instance: String,
    kind: Kind,
    subject: String,
    status: String,
    warning: bool,
}

#[derive(Serialize, Deserialize)]
struct Observation {
    at: i64,
    entries: Vec<Entry>,
    partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public: Option<public::Catalog>,
}

impl Observation {
    fn summary(&self) -> Value {
        json!({
            "at":self.at, "partial":self.partial, "entries":self.entries,
            "host_version":self.host_version, "service":self.service,
            "public_targets":self.public.as_ref().map(public::Catalog::len),
        })
    }
}

fn targets(snapshot: &Snapshot) -> (BTreeSet<Target>, bool) {
    let mut targets = BTreeSet::new();
    for plugin in &snapshot.plugins {
        let manifest = &plugin.manifest;
        if !plugin.enabled || plugin.status != "ready" || manifest.protocol != 1 {
            continue;
        }
        for kind in [Kind::Runtime, Kind::Account] {
            let Some(cap) = manifest.find(kind.capability()) else {
                continue;
            };
            if cap.effect != Effect::Read
                || cap.visibility != Visibility::Public
                || cap.version != 1
            {
                continue;
            }
            for app in &manifest.apps {
                if !valid_id(app) {
                    continue;
                }
                let instances = &manifest.instances;
                let defaults = ["default".to_owned()];
                for instance in if instances.is_empty() {
                    &defaults[..]
                } else {
                    &instances[..]
                } {
                    // A desktop may share the default login, or may not be
                    // verifiable at all. Don't infer a second identity from it.
                    if !valid_id(instance) || kind == Kind::Account && instance != "default" {
                        continue;
                    }
                    if targets.len() >= MAX_READS {
                        return (targets, true);
                    }
                    targets.insert(Target {
                        app: app.clone(),
                        instance: instance.clone(),
                        kind,
                    });
                }
            }
        }
    }
    (targets, false)
}

fn project(target: Target, reply: &Value) -> Option<Entry> {
    let result = &reply["result"];
    if reply["status"] != "ok"
        || result["app"] != target.app
        || result["instance"] != target.instance
    {
        return None;
    }
    let (subject, status) = match target.kind {
        Kind::Runtime => (
            match result["target"].as_str()? {
                name @ ("daemon" | "hub" | "desktop" | "cli") => name,
                _ => "other",
            },
            match result["status"].as_str()? {
                value @ ("running" | "stopped" | "unknown" | "unhealthy" | "unavailable") => value,
                _ => "unknown",
            },
        ),
        Kind::Account => (
            match result["source"].as_str()? {
                source @ ("daemon" | "hub" | "cli" | "local_metadata") => source,
                _ => "other",
            },
            match result["status"].as_str()? {
                value @ ("authenticated" | "signed_out" | "unavailable" | "unknown") => value,
                _ => "unknown",
            },
        ),
    };
    Some(Entry {
        app: target.app,
        instance: target.instance,
        kind: target.kind,
        subject: subject.into(),
        status: status.into(),
        warning: result["warnings"].as_array().is_some_and(|a| !a.is_empty()),
    })
}

async fn read(app: &App, node: &Node, target: Target) -> Option<Entry> {
    let mut invoke = Invoke::new(target.kind.capability(), json!({})).app(&target.app);
    invoke.instance.clone_from(&target.instance);
    invoke.node.clone_from(&node.id);
    let request = Request::new("invoke", json!(invoke));
    let reply = timeout(Duration::from_secs(9), app.dispatch_target(request, false))
        .await
        .ok()?
        .ok()?;
    project(target, &reply)
}

async fn observe(app: &App, node: &Node) -> Outcome<Observation> {
    let raw = app
        .dispatch_target(Request::new("snapshot", json!({"node":node.id})), false)
        .await?;
    let snapshot: Snapshot = serde_json::from_value(raw).map_err(|_| invalid())?;
    if snapshot.node.id != node.id || snapshot.node.role != node.role || !snapshot.node.online {
        return Err(invalid());
    }
    // Uptime belongs to the snapshot, not the end of the slower native probes.
    let at = now();
    let (targets, truncated) = targets(&snapshot);
    let count = targets.len();
    let public = public::catalog(&snapshot);
    let entries: Vec<Entry> = stream::iter(targets)
        .map(|target| read(app, node, target))
        .buffered(4)
        .filter_map(std::future::ready)
        .collect()
        .await;
    // The host responded even if every native status probe failed.
    Ok(Observation {
        at,
        service: snapshot.service,
        partial: truncated || entries.len() != count || public.is_none(),
        entries,
        host_version: public::version(snapshot.host_version.as_deref()),
        public,
    })
}

fn allowed(app: &App, node: &Node) -> bool {
    app.local(&node.id) || (app.core.node.role == Role::Hub && node.role == Role::Node)
}

impl Fleet {
    pub async fn report(&self, app: &App) -> Outcome<Value> {
        let _guard = timeout(Duration::from_secs(20), self.gate.lock())
            .await
            .map_err(|_| Fault::new("busy", "A fleet refresh is already running"))?;
        let store = app.core.store();
        let storage = |_| {
            Fault::new(
                "storage_error",
                "Could not access the last fleet observations",
            )
        };
        let mut observations: BTreeMap<String, Observation> =
            store.get(KEY).map_err(storage)?.unwrap_or_default();
        let nodes = app.network.nodes();
        let mut runs = stream::iter(nodes.into_iter().filter(|n| n.online && allowed(app, n)))
            .map(|node| async move {
                let session = app.network.session_id(&node.id);
                let outcome = timeout(Duration::from_secs(15), observe(app, &node)).await;
                (node.id, session, outcome)
            })
            .buffer_unordered(4);
        let end = Instant::now() + Duration::from_secs(25);
        let mut results = BTreeMap::new();
        while let Ok(Some((id, session, outcome))) = timeout_at(end, runs.next()).await {
            if let Ok(Ok(observation)) = outcome {
                results.insert(id, (session, observation));
            }
        }

        let current = app.network.nodes();
        observations.retain(|id, observation| {
            // Cached observations can outlive an upgrade. Apply today's
            // whitelist before either display or persistence.
            observation.service = observation
                .service
                .as_ref()
                .and_then(|view| service::checked(id, view));
            current
                .iter()
                .any(|node| node.id == *id && allowed(app, node))
        });
        let mut modes = Vec::with_capacity(current.len());
        let mut hub_live = false;
        for node in &current {
            let id = &node.id;
            let mode = if !allowed(app, node) {
                "restricted"
            } else if let Some((session, report)) = results.remove(id)
                && (app.local(id)
                    || (node.online && session.is_some() && session == app.network.session_id(id)))
            {
                if app.local(id) && app.core.node.role == Role::Hub {
                    hub_live = true;
                }
                observations.insert(id.clone(), report);
                "live"
            } else if observations.contains_key(id) {
                "historical"
            } else {
                "unknown"
            };
            modes.push(mode);
        }
        let baseline = observations.get(&app.core.node.id).filter(|_| hub_live);
        let mut rows = vec![];
        for (node, mode) in current.into_iter().zip(modes) {
            let observation = observations.get(&node.id);
            let comparison = if app.local(&node.id) {
                None
            } else {
                baseline.zip(observation).and_then(|(hub, peer)| {
                    let mut diff = public::compare(hub.public.as_ref()?, peer.public.as_ref()?);
                    diff["host_match"] = json!(
                        hub.host_version
                            .as_ref()
                            .zip(peer.host_version.as_ref())
                            .map(|(left, right)| left == right)
                    );
                    Some(diff)
                })
            };
            let summary = observation.map(Observation::summary);
            rows.push(
                json!({"node":node, "mode":mode, "observation":summary, "comparison":comparison}),
            );
        }
        // Local contracts can always be rediscovered. Only remote observations
        // need their public projection retained for offline comparisons.
        if let Some(local) = observations.get_mut(&app.core.node.id) {
            local.public = None;
        }
        store.set(KEY, &observations).map_err(storage)?;
        Ok(json!({"at":now(), "nodes":rows}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_created_before_host_versions_still_load_as_unknown() {
        let legacy: Observation = serde_json::from_value(json!({
            "at":4,"entries":[],"partial":false
        }))
        .unwrap();
        let view = legacy.summary();
        assert_eq!(view["at"], 4);
        assert!(view["host_version"].is_null());
        assert!(view["service"].is_null());
        assert!(view["public_targets"].is_null());
    }

    #[test]
    fn projects_only_matching_targets_and_known_status_values() {
        let target = || Target {
            app: "demo".into(),
            instance: "default".into(),
            kind: Kind::Account,
        };
        let mut reply = json!({"status":"ok","result":{"app":"demo","instance":"desktop",
            "source":"private value", "status":"private value", "warnings":["private value"],
            "path":"/private", "account_id":"private"}});
        assert!(project(target(), &reply).is_none());
        reply["result"]["instance"] = json!("default");
        let value = json!(project(target(), &reply).unwrap());
        assert_eq!(value["status"], "unknown");
        assert_eq!(value["warning"], true);
        assert!(!value.to_string().contains("private"));
    }
}
