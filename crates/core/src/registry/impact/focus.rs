//! A scope is made of routing addresses, never the cartesian product of
//! another application's private instances and an authorized target.
use super::*;

const MAX_TARGETS: usize = 512;

pub(super) struct Projection<'a> {
    pub targets: BTreeSet<(String, String)>,
    pub roots: BTreeSet<&'a str>,
    unscoped: BTreeSet<&'a str>,
}

fn binding_key(b: &Binding) -> (&str, &str, &str, &str) {
    (&b.capability, &b.plugin, &b.app, &b.instance)
}

impl<'a> Projection<'a> {
    pub fn new(
        old: &'a Registry,
        new: &'a Registry,
        focus: Focus<'_>,
        report: &mut report::Report,
    ) -> Self {
        let mut seeds = BTreeSet::new();
        let mut consumers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut unscoped = BTreeSet::new();
        for registry in [old, new] {
            for p in registry.plugins.values() {
                let manifest = &p.info.manifest;
                for cap in &manifest.capabilities {
                    if manifest.apps.is_empty() {
                        unscoped.insert(cap.id.as_str());
                    }
                    for child in &cap.inject {
                        consumers.entry(child.as_str()).or_default().insert(&cap.id);
                    }
                }
            }
        }
        let ids: BTreeSet<_> = old.plugins.keys().chain(new.plugins.keys()).collect();
        for id in ids {
            let before = old.plugins.get(id);
            let after = new.plugins.get(id);
            if matches!(focus, Focus::All) {
                report.permissions(id, before, after);
            }
            let changed = match (before, after) {
                (Some(a), Some(b)) => {
                    a.info.enabled != b.info.enabled
                        || a.info.status != b.info.status
                        || a.info.manifest != b.info.manifest
                        || a.info.grants != b.info.grants
                        || old.installed_digest(id) != new.installed_digest(id)
                }
                _ => true,
            };
            if changed {
                for p in before.into_iter().chain(after) {
                    seeds.extend(p.info.manifest.capabilities.iter().map(|c| c.id.as_str()));
                }
            }
        }
        let a: BTreeSet<_> = old.config.bindings.iter().map(binding_key).collect();
        let b: BTreeSet<_> = new.config.bindings.iter().map(binding_key).collect();
        for &(name, _, _, _) in a.symmetric_difference(&b) {
            seeds.insert(name);
            if let Some(g) = old.group(name) {
                seeds.extend(g.members.iter().copied());
            }
        }
        // Optional callbacks are deliberately absent: their loss is an
        // authorization change, not a pause of an independent handler.
        let mut roots = BTreeSet::new();
        while let Some(name) = seeds.pop_first() {
            if roots.insert(name)
                && let Some(parents) = consumers.get(name)
            {
                seeds.extend(parents);
            }
        }
        let targets = targets(old, new, focus, report);
        Self {
            targets,
            roots,
            unscoped,
        }
    }

    pub fn scope(
        &self,
        registry: &Registry,
        name: &str,
        app: &str,
        instance: &str,
    ) -> Option<Scope> {
        let scope = registry.group(name).map_or(Scope::Target, |g| g.scope);
        let applies = match scope {
            Scope::Application => !app.is_empty() && instance == "default",
            Scope::Global => app.is_empty() && instance == "default",
            Scope::Target => !app.is_empty() || self.unscoped.contains(name),
        };
        applies.then_some(scope)
    }
}

fn targets(
    old: &Registry,
    new: &Registry,
    focus: Focus<'_>,
    report: &mut report::Report,
) -> BTreeSet<(String, String)> {
    let mut apps = BTreeSet::new();
    match focus {
        Focus::Instance(app, instance) => return BTreeSet::from([(app.into(), instance.into())]),
        Focus::Application(app) => {
            apps.insert(app);
        }
        Focus::All => {
            apps.insert("");
            for registry in [old, new] {
                apps.extend(registry.target_owners.keys().map(|(_, app)| *app));
                apps.extend(registry.config.bindings.iter().map(|b| b.app.as_str()));
                apps.extend(
                    registry
                        .suites
                        .iter()
                        .flat_map(|s| s.members.iter().map(|m| m.app)),
                );
                for plugin in registry.plugins.values() {
                    apps.extend(plugin.info.manifest.apps.iter().map(String::as_str));
                }
            }
        }
    }
    let mut result = BTreeSet::new();
    'apps: for app in apps {
        let mut instances = BTreeSet::from(["default"]);
        for registry in [old, new] {
            for b in &registry.config.bindings {
                if (b.app.is_empty() || b.app == app) && !b.instance.is_empty() {
                    instances.insert(&b.instance);
                }
            }
            for plugin in registry.plugins.values() {
                let m = &plugin.info.manifest;
                if m.apps.is_empty() || m.apps.iter().any(|a| a == app) {
                    instances.extend(m.instances.iter().map(String::as_str));
                }
            }
        }
        for instance in instances {
            if result.len() == MAX_TARGETS {
                report.limit();
                break 'apps;
            }
            result.insert((app.into(), instance.into()));
        }
    }
    result
}
