//! Static declarations can be reviewed without running a candidate. Installation
//! pins an exact declaration, local registration state and the staged bytes.
use super::{Registry, bad, release::Candidate, verify};
use crate::Core;
use agentdrome_contracts::{Fault, Invoke, Manifest, Outcome, PROTOCOL, valid_id};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File, io::Read};
#[cfg(test)]
mod tests;

pub struct CatalogEntry {
    pub source: String,
    pub index: String,
    pub index_sha256: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub actual_sha256: String,
    pub manifest: Manifest,
}

// No catalog action should require resolving an external schema document.
fn self_contained(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().all(|(key, child)| {
            if matches!(key.as_str(), "$ref" | "$recursiveRef" | "$dynamicRef") {
                child.as_str().is_some_and(|s| s.starts_with('#'))
            } else {
                self_contained(child)
            }
        }),
        Value::Array(items) => items.iter().all(self_contained),
        _ => true,
    }
}

fn check_declaration(m: &Manifest) -> Outcome<()> {
    if m.capabilities
        .iter()
        .any(|c| !self_contained(&c.input_schema) || !self_contained(&c.output_schema))
    {
        return Err(bad("Catalog schemas must be self-contained"));
    }
    for names in [&m.permissions, &m.requires, &m.apps, &m.instances] {
        if names.iter().any(|s| !valid_id(s))
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
        {
            return Err(bad("Invalid or duplicate permission, dependency or target"));
        }
    }
    Ok(())
}

pub fn check_manifest(m: &Manifest) -> Outcome<()> {
    check_declaration(m)?;
    verify(m)
}

fn differences(before: Option<&[String]>, after: &[String]) -> Value {
    let Some(before) = before else {
        return json!({"previous":null,"proposed":after,"added":null,"removed":null});
    };
    let previous = BTreeSet::from_iter(before.iter());
    let proposed = BTreeSet::from_iter(after.iter());
    json!({"previous":previous,"proposed":proposed,
        "added":proposed.difference(&previous).collect::<Vec<_>>(),
        "removed":previous.difference(&proposed).collect::<Vec<_>>()})
}

impl Registry {
    pub(super) fn review(&self, node: &str, entry: &CatalogEntry) -> Value {
        let m = &entry.manifest;
        let id = &m.id;
        let current = self.plugins.get(id);
        let old = self.config.manifests.get(id).or_else(|| {
            current
                .filter(|p| p.info.status != "failed")
                .map(|p| &p.info.manifest)
        });
        // A failed legacy registration without a cached manifest has unknown
        // authority. Its placeholder version must never appear as evidence.
        let empty = current.is_none().then_some(&[][..]);
        let permissions = old.map(|m| m.permissions.as_slice()).or(empty);
        let requires = old.map(|m| m.requires.as_slice()).or(empty);
        let details = self.manifest_report(m, &entry.sha256);
        let error = check_declaration(m).and_then(|_| self.compatible(m)).err();
        let reserved = m
            .capabilities
            .iter()
            .any(|c| self.builtin_only.contains_key(c.id.as_str()))
            || m.requires.iter().any(|id| self.host_only(id));
        let incomplete = details["groups"]
            .as_array()
            .is_some_and(|groups| groups.iter().any(|g| !g["problem"].is_null()));
        let compatible = error.is_none() && !reserved && !incomplete;
        #[cfg(target_os = "linux")]
        let package_conflict = self.ensure_standalone_program(id, &entry.sha256).is_err();
        #[cfg(not(target_os = "linux"))]
        let package_conflict = false;
        let reason = if entry.actual_sha256 != entry.sha256 {
            "digest_mismatch"
        } else if let Some(conflict) = self.name_conflict(id) {
            conflict
        } else if current.is_some() || self.config.installed.contains_key(id) {
            "already_registered"
        } else if self.config.bindings.iter().any(|b| &b.plugin == id)
            || self.config.grants.contains_key(id)
            || self.config.manifests.contains_key(id)
            || self.config.previous.contains_key(id)
        {
            "retained_registration"
        } else if package_conflict
            || self
                .config
                .installed
                .values()
                .any(|hash| hash == &entry.sha256)
            || self
                .config
                .previous
                .values()
                .any(|v| v.hash == entry.sha256)
        {
            "registered_program"
        } else if reserved {
            "host_restricted"
        } else if incomplete {
            "incomplete_group"
        } else if error.is_some() {
            "incompatible_contract"
        } else {
            ""
        };
        // The owner of a dependency can be selected by a legacy binding for
        // any sibling, even when that dependency was added after the binding.
        let mut routes = BTreeSet::new();
        for required in &m.requires {
            if let Some(group) = self.group(required) {
                routes.extend(group.members.iter().copied());
            } else {
                routes.insert(required.as_str());
            }
        }
        let bindings: Vec<_> = self
            .config
            .bindings
            .iter()
            .filter(|b| {
                &b.plugin == id
                    || m.find(&b.capability).is_some()
                    || routes.contains(b.capability.as_str())
            })
            .collect();
        let mut report = json!({
            "node":node,"host_protocol":PROTOCOL,"source":entry.source,"index":entry.index,
            "index_sha256":entry.index_sha256,"file":entry.file,"size":entry.size,"id":id,"version":m.version,
            "sha256":entry.sha256,"actual_sha256":entry.actual_sha256,"manifest":m,
            "permissions":differences(permissions,&m.permissions),"requires":differences(requires,&m.requires),
            "dependencies":details["dependencies"],"groups":details["groups"],
            "current_version":old.map(|m|&m.version),"current_sha256":details["current_sha256"],
            "current_builtin":current.map(|p|p.is_distribution()),"current_status":current.map(|p|&p.info.status),
            "current_apps":old.map(|m|&m.apps),"current_instances":old.map(|m|&m.instances),
            "current_enabled":current.map(|p|p.info.enabled),"grants":details["grants"],"bindings":bindings,
            "changes_grants":false,"changes_bindings":false,"install_enabled":false,
            "compatible":compatible,"contract_error":error.map(|e|e.message),
            "safe":reason.is_empty(),"reason":reason,"executed":false,"installed":false
        });
        let mut hash = Sha256::new();
        hash.update(b"agentdrome.catalog.install.v1\0");
        hash.update(report.to_string());
        report["plan_sha256"] = json!(hex::encode(hash.finalize()));
        report
    }
}

impl Core {
    pub async fn catalog_plan(&self, entry: &CatalogEntry) -> Value {
        self.registry.read().await.review(&self.node.id, entry)
    }

    /// New registrations only. The host checks the user's explicit trust and
    /// digest pin before handing over the reviewed file descriptor.
    pub async fn install_catalog(
        &self,
        entry: &CatalogEntry,
        file: File,
        expect: &str,
    ) -> Outcome<Value> {
        let _lock = self.mutation.write().await;
        let mut registry = self.registry.write().await;
        let mut report = registry.review(&self.node.id, entry);
        if report["safe"] != true || report["plan_sha256"] != expect {
            return Err(Fault::new(
                "conflict",
                "The candidate or registry changed. Review the catalog plan again.",
            ));
        }
        let candidate = Candidate::copy(
            &self.store,
            file.take(entry.size.saturating_add(1)),
            Some(&entry.sha256),
        )
        .await?;
        if candidate.manifest != entry.manifest {
            return Err(bad(
                "The executable manifest differs from the reviewed catalog declaration",
            ));
        }
        let plugin = registry.install_candidate(&self.store, candidate, &[])?;
        self.log(
            &Invoke::new("plugin.install", Value::Null),
            &plugin.manifest.id,
            "installed",
            "",
        )?;
        report["executed"] = json!(true);
        report["installed"] = json!(true);
        Ok(report)
    }
}
