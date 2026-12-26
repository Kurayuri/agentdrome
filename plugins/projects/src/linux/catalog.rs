//! Read only a whitelisted projection. Lists include local declarations,
//! environment references and paths that must never enter project replies.
use super::model::{Check, Item, Kind, MAX_REV, Owner, hash};
use agentdrome_plugin_sdk::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub enabled: Option<bool>,
    pub revision: Option<u64>,
    pub sha256: Option<String>,
    pub receipt: Option<String>,
}
impl State {
    pub fn valid(&self, kind: Kind) -> bool {
        self.receipt.as_deref().is_none_or(hash)
            && self.revision.is_none_or(|r| (1..=MAX_REV).contains(&r))
            && if kind == Kind::Mcp {
                self.enabled.is_some() == self.revision.is_some() && self.sha256.is_none()
            } else {
                self.enabled.is_some()
                    && (self.enabled == Some(true)) == self.revision.is_some()
                    && self.revision.is_some() == self.sha256.is_some()
                    && self.sha256.as_deref().is_none_or(hash)
            }
    }
    pub fn without_receipt(&self) -> Self {
        Self {
            receipt: None,
            ..self.clone()
        }
    }
}

pub struct Record {
    pub owner: Owner,
    pub revision: u64,
    pub digest: String,
    pub version: Option<String>,
    pub current: State,
}

pub fn version(v: &str) -> bool {
    v.len() <= 64 && !v.contains('+') && semver::Version::parse(v).is_ok()
}

pub fn hex(v: &Value) -> Check<String> {
    v.as_str()
        .filter(|s| hash(s))
        .map(str::to_owned)
        .ok_or("invalid_response")
}

fn revision(v: &Value) -> Check<u64> {
    v.as_u64()
        .filter(|r| (1..=MAX_REV).contains(r))
        .ok_or("invalid_response")
}

fn mcp(row: &Value) -> Check<State> {
    let managed = row["managed"].as_bool().ok_or("invalid_response")?;
    match row["status"].as_str() {
        Some("matched") if managed => {}
        Some("absent") if !managed => {}
        Some("unmanaged") => return Err("unmanaged"),
        Some("modified") => return Err("modified"),
        Some("pending_sync") => return Err("pending_sync"),
        _ => return Err("configuration_conflict"),
    }
    if !managed
        && (row.get("enabled") != Some(&Value::Null)
            || row.get("managed_revision") != Some(&Value::Null))
    {
        return Err("invalid_response");
    }
    Ok(State {
        enabled: if managed {
            Some(row["enabled"].as_bool().ok_or("invalid_response")?)
        } else {
            None
        },
        revision: if managed {
            Some(revision(&row["managed_revision"])?)
        } else {
            None
        },
        sha256: None,
        receipt: match row.get("receipt") {
            Some(Value::Null) => None,
            _ => Some(hex(&row["receipt"])?),
        },
    })
}

fn resource(row: &Value, kind: Kind) -> Check<State> {
    if row["kind"] != json!(kind) {
        return Err("wrong_resource_kind");
    }
    let enabled = row["enabled"].as_bool().ok_or("invalid_response")?;
    match row["status"].as_str() {
        Some("enabled" | "outdated") if enabled => {}
        Some("disabled") if !enabled => {}
        Some("modified") => return Err("modified"),
        _ => return Err("configuration_conflict"),
    }
    if !enabled && row.get("deployed") != Some(&Value::Null) {
        return Err("invalid_response");
    }
    Ok(State {
        enabled: Some(enabled),
        revision: enabled
            .then(|| revision(&row["deployed"]["revision"]))
            .transpose()?,
        sha256: enabled
            .then(|| hex(&row["deployed"]["sha256"]))
            .transpose()?,
        receipt: match row.get("rollback") {
            Some(Value::Null) => None,
            _ => Some(hex(&row["rollback"]["receipt"])?),
        },
    })
}

#[derive(Default)]
pub struct Catalog {
    mcp: Option<Check<Value>>,
    resources: Option<Check<Value>>,
}

impl Catalog {
    pub fn read(&mut self, ctx: &mut Context, app: &str, kind: Kind, id: &str) -> Check<Record> {
        let name = kind.deps()[0];
        let owner = Owner::resolve(ctx, name)?;
        let server = kind == Kind::Mcp;
        let cache = if server {
            &mut self.mcp
        } else {
            &mut self.resources
        };
        let data = cache
            .get_or_insert_with(|| ctx.call(name, json!({})).map_err(|_| "catalog_unavailable"))
            .as_ref()
            .map_err(|e| *e)?;
        if data["app"] != app || data["scope"] != kind.scope() || !server && data["status"] != "ok"
        {
            return Err("catalog_unavailable");
        }
        let mut rows = data[if server { "servers" } else { "items" }]
            .as_array()
            .ok_or("invalid_response")?
            .iter()
            .filter(|row| row["id"] == id);
        let row = rows.next().ok_or("missing_reference")?;
        if rows.next().is_some() {
            return Err("ambiguous_reference");
        }
        let (digest, version, current) = if server {
            (hex(&row["digest"])?, None, mcp(row)?)
        } else {
            let v = row["version"]
                .as_str()
                .filter(|s| version(s))
                .ok_or("invalid_response")?;
            (
                hex(&row["sha256"])?,
                Some(v.to_owned()),
                resource(row, kind)?,
            )
        };
        let revision = revision(&row["revision"])?;
        if current.revision.is_some_and(|r| r > revision)
            || !server
                && current.revision == Some(revision)
                && current.sha256.as_ref() != Some(&digest)
        {
            return Err("inconsistent_readback");
        }
        Ok(Record {
            owner,
            revision,
            digest,
            version,
            current,
        })
    }

    pub fn pinned(&mut self, ctx: &mut Context, app: &str, item: &Item) -> Check<Record> {
        let row = self.read(ctx, app, item.kind, &item.id)?;
        if row.revision != item.revision {
            return Err("stale_revision");
        }
        Ok(row)
    }
}
