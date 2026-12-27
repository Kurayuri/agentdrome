//! Compare public contracts, never plugin package versions, plugin names or
//! configuration. Keep only the projection needed to re-compare an offline
//! node with today's hub, even if the hub's own plugin set has changed.
use agentdrome_contracts::{PROTOCOL, Snapshot, Visibility, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_DECLARATIONS: usize = 1024;
const MAX_CHANGES: usize = 48;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum State {
    Disabled,
    Unavailable,
    Ready,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Signature {
    state: State,
    versions: BTreeSet<u16>,
}

pub(super) type Catalog = BTreeMap<String, Signature>;

// Reject arbitrary text, paths or terminal escapes in reported metadata.
pub(super) fn version(value: Option<&str>) -> Option<String> {
    let text = value?;
    if text.len() > 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return None;
    }
    let mut parts = text.split(['-', '+']).next()?.split('.');
    for _ in 0..3 {
        let v = parts.next()?;
        if v.parse::<u64>().is_err() {
            return None;
        }
    }
    parts.next().is_none().then(|| text.to_owned())
}

fn scopes(values: &[String]) -> impl Iterator<Item = &str> {
    values
        .iter()
        .map(String::as_str)
        .chain(values.is_empty().then_some("*"))
}

pub(super) fn catalog(snapshot: &Snapshot) -> Option<Catalog> {
    let mut result = Catalog::new();
    let mut remaining = MAX_DECLARATIONS;
    for plugin in &snapshot.plugins {
        let m = &plugin.manifest;
        let state = if plugin.status == "disabled" {
            State::Disabled
        } else if plugin.enabled && plugin.status == "ready" && m.protocol == PROTOCOL {
            State::Ready
        } else {
            State::Unavailable
        };
        for cap in m
            .capabilities
            .iter()
            .filter(|c| c.visibility == Visibility::Public)
        {
            if !valid_id(&cap.id) || cap.version == 0 {
                return None;
            }
            for app in scopes(&m.apps) {
                for instance in scopes(&m.instances) {
                    // Bound the Cartesian product and fail closed on invalid
                    // identifiers. A partial catalog would imply false absences.
                    remaining = remaining.checked_sub(1)?;
                    if (app != "*" && !valid_id(app)) || (instance != "*" && !valid_id(instance)) {
                        return None;
                    }
                    let key = format!("{}/{app}/{instance}", cap.id);
                    let item = result.entry(key).or_insert_with(|| Signature {
                        state,
                        versions: BTreeSet::new(),
                    });
                    // A disabled alternative is irrelevant when another
                    // implementation offers the same public target.
                    if state > item.state {
                        item.state = state;
                        item.versions.clear();
                    }
                    if state == item.state {
                        item.versions.insert(cap.version);
                    }
                }
            }
        }
    }
    Some(result)
}

pub(super) fn compare(hub: &Catalog, node: &Catalog) -> Value {
    let mut rows = Vec::new();
    let mut total = 0;
    for key in hub.keys().chain(node.keys()).collect::<BTreeSet<_>>() {
        let left = hub.get(key);
        let right = node.get(key);
        if left != right {
            total += 1;
            if rows.len() < MAX_CHANGES {
                rows.push(json!({"target":key,"hub":left,"node":right}));
            }
        }
    }
    json!({"total":total,"changes":rows,"truncated":rows.len()<total})
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_contracts::{Capability, Effect, Manifest};

    fn snapshot() -> Snapshot {
        let mut m = Manifest::new("secret-plugin", "secret-title", "")
            .app("demo")
            .instance("default")
            .capability(
                Capability::new("sample.read", "secret-title", Effect::Read)
                    .output(json!({"secret-schema": true})),
            )
            .capability(
                Capability::new("secret.local", "local only", Effect::Read)
                    .visibility(Visibility::Local),
            )
            .capability(
                Capability::new("secret.private", "internal", Effect::Write)
                    .visibility(Visibility::Private),
            );
        m.version = "8.9.0".into();
        serde_json::from_value(json!({
            "node":{"role":"node","id":"test","name":"name","online":true,"last_seen":1},
            "nodes":[], "bindings":[],
            "plugins":[{"manifest":m,"status":"ready","enabled":true,"builtin":false}]
        }))
        .unwrap()
    }

    #[test]
    fn compares_public_versions_without_leaking_manifests_or_inferring_a_host() {
        let mut snapshot = snapshot();
        assert!(version(snapshot.host_version.as_deref()).is_none());
        assert!(version(Some("1.2.3\nsecret")).is_none());
        assert!(version(Some("18446744073709551616.2.3")).is_none());
        assert_eq!(version(Some("0.2.0-rc.1")).as_deref(), Some("0.2.0-rc.1"));
        let hub = catalog(&snapshot).unwrap();
        assert_eq!(hub.len(), 1);
        assert!(!json!(hub).to_string().contains("secret"));
        snapshot.plugins[0].manifest.version = "7.0.0".into();
        assert_eq!(compare(&hub, &catalog(&snapshot).unwrap())["total"], 0);
        snapshot.plugins[0].manifest.capabilities[0].version = 2;
        let diff = compare(&hub, &catalog(&snapshot).unwrap());
        assert_eq!(diff["total"], 1);
        assert_eq!(diff["changes"][0]["target"], "sample.read/demo/default");
        assert_eq!(diff["changes"][0]["hub"]["versions"], json!([1]));
        assert_eq!(diff["changes"][0]["node"]["versions"], json!([2]));
    }

    #[test]
    fn distinguishes_a_disabled_target_from_a_missing_or_replaced_one() {
        let mut snapshot = snapshot();
        let ready = snapshot.plugins[0].clone();
        let hub = catalog(&snapshot).unwrap();
        snapshot.plugins[0].enabled = false;
        snapshot.plugins[0].status = "disabled".into();
        let disabled = compare(&hub, &catalog(&snapshot).unwrap());
        assert_eq!(disabled["changes"][0]["node"]["state"], "disabled");
        assert!(compare(&hub, &Catalog::new())["changes"][0]["node"].is_null());
        snapshot.plugins.push(ready);
        assert_eq!(compare(&hub, &catalog(&snapshot).unwrap())["total"], 0);
    }

    #[test]
    fn limits_diff_size_and_never_compares_an_incomplete_projection() {
        let mut snapshot = snapshot();
        let many = |n: usize| (0..n).map(|i| format!("app-{i}")).collect();
        snapshot.plugins[0].manifest.apps = many(MAX_CHANGES + 1);
        let diff = compare(&Catalog::new(), &catalog(&snapshot).unwrap());
        assert_eq!(diff["truncated"], true);
        assert_eq!(diff["changes"].as_array().unwrap().len(), MAX_CHANGES);
        assert_eq!(diff["total"], MAX_CHANGES + 1);
        snapshot.plugins[0].manifest.apps = many(MAX_DECLARATIONS + 1);
        assert!(catalog(&snapshot).is_none());
    }
}
