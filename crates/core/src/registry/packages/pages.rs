//! Resolve a published navigation entry on its owner node. The package,
//! page and allowed queries come from a verified registration. A caller
//! cannot specify a file, executable, phase or authority.
mod actions;
mod selection;

use super::{Registry, Release, changed};
use crate::{
    Core, internal_error,
    package::{MAX_PAGE_BYTES, PackageNavigation, PackagePageAccess, PackagePageTarget},
    registry::{Plugin, Target},
};
use agentdrome_contracts::{
    Capability, Effect, ExecutionKind, Fault, Invoke, Outcome, Phase, Visibility,
};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_ENTRIES: usize = 512;

fn unavailable() -> Fault {
    Fault::new(
        "conflict",
        "Page or service changed. Refresh the directory.",
    )
}

struct Page<'a> {
    entry: &'a PackageNavigation,
    release: &'a Release,
    effect: Effect,
    generation: String,
    queries: Vec<String>,
}

impl Page<'_> {
    fn visible(&self, access: PackagePageAccess) -> bool {
        self.effect == Effect::Read || access == PackagePageAccess::ReadWrite
    }

    fn describe(&self, app: &str, instance: &str) -> Value {
        let sha = self.entry.page.as_ref().and_then(|name| {
            self.release
                .manifest
                .resources
                .iter()
                .find(|r| &r.path == name)
                .map(|r| &r.sha256)
        });
        json!({
            "plugin":self.entry.plugin,"capability":self.entry.capability,
            "app":app,"instance":instance,"generation":self.generation,
            "title":self.entry.title,"effect":self.effect,
            "queries":if sha.is_some() { self.queries.as_slice() } else { &[] },"sha256":sha,
        })
    }
}

impl Core {
    /// Never mount or invoke code for discovery. A busy or withdrawn script
    /// is absent until the resident worker acknowledges that exact scope.
    pub async fn package_pages(self: &Arc<Self>, access: PackagePageAccess) -> Outcome<Value> {
        let core = self.clone();
        let registry = self.registry.pin().await;
        let revision = registry.generation;
        let pages = tokio::task::spawn_blocking(move || {
            let mut pages = Vec::new();
            let mut budget = MAX_ENTRIES * 4;
            for record in registry.config.packages.values() {
                let release = &record.active;
                for entry in &release.manifest.navigation {
                    let Ok(plugin) = registry.plugin(&entry.plugin) else {
                        continue;
                    };
                    let m = &plugin.info.manifest;
                    let apps = if m.apps.is_empty() {
                        &[String::new()][..]
                    } else {
                        &m.apps
                    };
                    let instances = if m.instances.is_empty() {
                        &["default".to_owned()][..]
                    } else {
                        &m.instances
                    };
                    for app in apps {
                        for instance in instances {
                            if budget == 0 || pages.len() == MAX_ENTRIES {
                                return json!({"entries":pages,"truncated":true});
                            }
                            budget -= 1;
                            if let Some(page) =
                                core.project(&registry, release, entry, app, instance)
                                && page.visible(access)
                            {
                                pages.push(page.describe(app, instance));
                            }
                        }
                    }
                }
            }
            json!({"entries":pages,"truncated":false})
        })
        .await
        .map_err(internal_error)?;
        if self.generation().await != revision {
            return Err(unavailable());
        }
        Ok(pages)
    }

    /// Read only the HTML declared for this capability. Reopen and verify
    /// the entire installed release, including its private directory seal.
    pub async fn package_page(
        &self,
        target: &PackagePageTarget,
        access: PackagePageAccess,
    ) -> Outcome<Value> {
        let registry = self.registry.pin().await;
        let page = self.selected_page(&registry, target)?;
        if !page.visible(access) {
            return Err(unavailable());
        }
        let path = page.entry.page.clone().ok_or_else(unavailable)?;
        let release = page.release.clone();
        let home = self.store.home().to_path_buf();
        let html = tokio::task::spawn_blocking(move || {
            let candidate = release.read(&home).map_err(|_| changed())?;
            let bytes = candidate
                .resource(&path)
                .filter(|data| !data.is_empty() && data.len() <= MAX_PAGE_BYTES)
                .ok_or_else(unavailable)?;
            std::str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| unavailable())
        })
        .await
        .map_err(internal_error)??;
        let current = self.registry.pin().await;
        let mut result = self
            .selected_page(&current, target)?
            .describe(&target.app, &target.instance);
        result["html"] = json!(html);
        Ok(result)
    }
}
