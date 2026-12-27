//! A ProcessV1 manifest is executable code. Only explicit discovery reaches
//! Backend::discover. Registration and rollback use the exact reviewed bytes.
use super::{Registry, bad, changed};
use crate::{
    CatalogEntry, Core, check_manifest,
    registry::{
        digest,
        release::{Candidate, Version, installed},
    },
};
use agentdrome_contracts::{Manifest, Outcome};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Read,
};

pub struct WebCandidate(Candidate);

impl Registry {
    fn program_report(
        &self,
        grants: &crate::Grants,
        node: &str,
        version: &Version,
        rollback: bool,
    ) -> Outcome<Value> {
        let m = &version.manifest;
        #[cfg(target_os = "linux")]
        self.ensure_standalone_program(&m.id, &version.hash)?;
        check_manifest(m)?;
        let entry = CatalogEntry {
            source: "verified".into(),
            index: String::new(),
            file: String::new(),
            size: 0,
            index_sha256: String::new(),
            sha256: version.hash.clone(),
            actual_sha256: version.hash.clone(),
            manifest: m.clone(),
        };
        let planning = self.review(node, &entry);
        let details = self.manifest_report(m, &version.hash);
        let replace = self.config.installed.contains_key(&m.id);
        let compatible = planning["compatible"] == true;
        let ready = if replace {
            if !rollback {
                self.verify_executable(self.plugin(&m.id)?)?;
            }
            compatible && planning["reason"] == "already_registered" && details["in_place"] == true
        } else {
            !rollback && planning["safe"] == true
        };
        let current = self.plugins.get(&m.id);
        let next_enabled = current.is_some_and(|p| p.info.enabled);
        let capabilities:Vec<_> = m.capabilities.iter().map(|c|
            json!({"id":c.id,"version":c.version,"effect":c.effect,"visibility":c.visibility})).collect();
        let impact = self.program_impact(grants, node, version, ready && replace)?;
        Ok(json!({
            "impact":impact,
            "id":m.id,"version":m.version,"sha256":version.hash,"protocol":m.protocol,
            "apps":m.apps,"instances":m.instances,"capabilities":capabilities,
            "requires":planning["requires"],"permissions":planning["permissions"],
            "dependencies":planning["dependencies"],"groups":planning["groups"],
            "current_version":planning["current_version"],"current_sha256":planning["current_sha256"],
            "bindings":planning["bindings"],"current_grants":planning["grants"],"next_grants":[],
            "enabled":next_enabled,"data_retained":true,"changes_bindings":false,
            "compatible":compatible,"ready":ready,"generation":self.generation,
            "reason":if ready {Value::Null} else if replace {details["reasons"].clone()} else {planning["reason"].clone()},
            "action":if rollback {"rollback"} else if replace {"upgrade"} else {"install"}
        }))
    }
}

impl WebCandidate {
    fn version(&self) -> Version {
        Version {
            hash: self.0.hash.clone(),
            manifest: self.0.manifest.clone(),
        }
    }
}

impl Core {
    /// The caller must obtain a separate, explicit code execution confirmation
    /// for this digest and source. Recheck admission after copying and hashing.
    pub async fn web_discover(
        &self,
        file: File,
        size: u64,
        digest: &str,
        declaration: Option<&Manifest>,
        admit: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<WebCandidate> {
        if size == 0
            || size > 128 * 1024 * 1024
            || !file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == size)
        {
            return Err(changed());
        }
        let candidate =
            Candidate::copy_checked(&self.store, file.take(size + 1), Some(digest), admit).await?;
        if declaration.is_some_and(|m| *m != candidate.manifest) {
            return Err(changed());
        }
        check_manifest(&candidate.manifest)?;
        Ok(WebCandidate(candidate))
    }

    pub async fn web_program_plan(&self, program: &WebCandidate) -> Outcome<Value> {
        self.registry.read().await.program_report(
            &self.grants,
            &self.node.id,
            &program.version(),
            false,
        )
    }

    pub async fn web_publish(
        &self,
        program: WebCandidate,
        approved: &Value,
        admit: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        let version = program.version();
        let snapshot = self.registry.pin().await;
        let preview = snapshot.program_report(&self.grants, &self.node.id, &version, false)?;
        if preview["ready"] != true || preview != *approved {
            return Err(changed());
        }
        let _drain = if preview["action"] == "upgrade" {
            Some(self.drain_program(snapshot, &version.manifest.id).await?)
        } else {
            None
        };
        let _gate = self.mutation.write().await;
        let mut registry = self.registry.write().await;
        let report = registry.program_report(&self.grants, &self.node.id, &version, false)?;
        if report["ready"] != true || report != *approved {
            return Err(changed());
        }
        admit()?;
        if report["action"] == "upgrade" {
            program.0.publish(&self.store)?;
            registry.publish_replacement(&self.store, version)?;
        } else {
            registry.install_candidate(&self.store, program.0, &[])?;
        }
        Ok(report)
    }

    pub async fn web_rollback(
        &self,
        id: &str,
        approved: Option<&Value>,
        admit: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        let _drain = if let Some(plan) = approved {
            let snapshot = self.registry.pin().await;
            if plan["id"] != id
                || plan["generation"] != snapshot.generation
                || plan["ready"] != true
            {
                return Err(changed());
            }
            Some(self.drain_program(snapshot, id).await?)
        } else {
            None
        };
        let _gate = if approved.is_some() {
            Some(self.mutation.write().await)
        } else {
            None
        };
        let mut registry = self.registry.write().await;
        let previous = registry
            .config
            .previous
            .get(id)
            .filter(|v| {
                v.manifest.id == id
                    && v.hash.len() == 64
                    && v.hash.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .cloned()
            .ok_or_else(|| bad("No retained release"))?;
        let file = installed(self.store.home(), &previous.hash);
        if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file())
            || digest(&file)? != previous.hash
        {
            return Err(changed());
        }
        let report = registry.program_report(&self.grants, &self.node.id, &previous, true)?;
        if let Some(approved) = approved {
            if report != *approved || report["ready"] != true {
                return Err(changed());
            }
            admit()?;
            registry.publish_replacement(&self.store, previous)?;
        }
        Ok(report)
    }
}
