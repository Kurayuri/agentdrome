use super::*;
use sha2::{Digest, Sha256};

impl Core {
    fn activation(
        &self,
        registry: &Registry,
        request: &Invoke,
        owner: &str,
    ) -> Option<(Effect, Vec<u64>)> {
        let name = &request.capability;
        if name.starts_with("plugin.") || registry.host_only(name) {
            return None;
        }
        let service = registry.resolve(request, 1).ok()?;
        let (plugin, cap) = (service.provider, service.capability);
        if plugin.id() != owner || cap.visibility != Visibility::Public {
            return None;
        }
        registry.verify_service(plugin, name).ok()?;
        let mut scripts = vec![];
        let mut ready = |provider: &Plugin, capability: &Capability| {
            if provider.info.execution != Some(ExecutionKind::Cordis) {
                return true;
            }
            let mut req = request.clone();
            req.capability.clone_from(&capability.id);
            let Some(generation) = self.scripts.page_activation(provider.id(), &req) else {
                return false;
            };
            scripts.push(generation);
            true
        };
        if !ready(plugin, cap) {
            return None;
        }
        registry
            .walk_injected(
                &self.grants,
                Target {
                    node: &self.node.id,
                    app: &request.app,
                    instance: &request.instance,
                },
                (plugin, cap),
                &[],
                None,
                ready,
            )
            .ok()?;
        Some((cap.effect.clone(), scripts))
    }

    pub(super) fn project<'a>(
        &self,
        registry: &Registry,
        release: &'a Release,
        entry: &'a PackageNavigation,
        app: &str,
        instance: &str,
    ) -> Option<Page<'a>> {
        let request = |name: &str| {
            let mut req = Invoke::new(name, Value::Null).app(app);
            req.instance = instance.to_owned();
            req
        };
        let (effect, mut scopes) =
            self.activation(registry, &request(&entry.capability), &entry.plugin)?;
        if let Some(path) = &entry.page {
            let resource = release
                .manifest
                .resources
                .iter()
                .find(|r| r.path == *path)?;
            let home = super::super::archive::open_dir(self.store.home()).ok()?;
            resource
                .check_page(&home, &format!("packages/{}", release.sha256))
                .ok()?;
        }
        let mut queries = Vec::new();
        // A declarative read opens only its own form. An isolated page must
        // name each readable capability explicitly, including its main one.
        if entry.page.is_none() && effect == Effect::Read {
            queries.push(entry.capability.clone());
        }
        for name in &entry.queries {
            if let Some((Effect::Read, generations)) =
                self.activation(registry, &request(name), &entry.plugin)
            {
                queries.push(name.clone());
                scopes.extend(generations);
            }
        }
        // A node may replace a worker without changing registry settings.
        // Include all observed activations and the exact filtered query set.
        let key = (
            &self.node.id,
            registry.generation,
            &release.sha256,
            &entry.plugin,
            &entry.capability,
            app,
            instance,
            &queries,
            scopes,
        );
        let generation = hex::encode(Sha256::digest(serde_json::to_vec(&key).ok()?));
        Some(Page {
            entry,
            release,
            effect,
            generation,
            queries,
        })
    }

    pub(super) fn selected_page<'a>(
        &self,
        registry: &'a Registry,
        target: &PackagePageTarget,
    ) -> Outcome<Page<'a>> {
        let owner = registry
            .package_owner(&target.plugin)
            .ok_or_else(unavailable)?;
        let release = &registry
            .config
            .packages
            .get(owner)
            .ok_or_else(unavailable)?
            .active;
        let entry = release
            .manifest
            .navigation
            .iter()
            .find(|e| e.plugin == target.plugin && e.capability == target.capability)
            .ok_or_else(unavailable)?;
        let manifest = &registry.plugin(&target.plugin)?.info.manifest;
        // A wildcard expands to the same canonical target as the directory.
        // Neither an iframe nor a caller can invent an unlisted instance.
        if manifest.apps.is_empty() && !target.app.is_empty()
            || manifest.instances.is_empty() && target.instance != "default"
        {
            return Err(unavailable());
        }
        self.project(registry, release, entry, &target.app, &target.instance)
            .filter(|page| page.generation == target.generation)
            .ok_or_else(unavailable)
    }
}
