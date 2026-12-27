pub(crate) use agentdrome_contracts::BindingScope as Scope;
use agentdrome_contracts::{Call, Manifest};
use serde_json::Value;

#[derive(Clone)]
struct Invalidation {
    writes: &'static [&'static str],
    changed: fn(&Call, &Value) -> bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Group {
    pub members: &'static [&'static str],
    pub scope: Scope,
}

impl Group {
    /// The host may dispatch any member of the family. Partial declarations
    /// cannot be used even when there is only one candidate for a member.
    pub fn incompatibility(self, manifest: &Manifest) -> Option<String> {
        if let Some(id) = self.members.iter().find(|id| manifest.find(id).is_none()) {
            return Some(format!("缺少 {id}"));
        }
        match self.scope {
            Scope::Global if !manifest.apps.is_empty() || !manifest.instances.is_empty() => {
                Some("全局实现须将 apps 和 instances 留空".into())
            }
            Scope::Application
                if !manifest.instances.is_empty()
                    && !manifest.instances.iter().any(|id| id == "default") =>
            {
                Some("按应用调度的实现须支持 default 实例".into())
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct DefaultBinding {
    pub initial: &'static str,
    pub members: &'static [&'static str],
    pub application: Option<&'static str>,
}

/// Private calls need a host grant as well as a declared dependency.
/// Policies are provided by the application composition root.
#[derive(Clone, Default)]
pub struct Grants {
    pub(crate) cached_manifests_only: bool,
    pub(crate) target_owners: Vec<(&'static str, &'static str, &'static str)>,
    pub(crate) serialized: std::collections::BTreeSet<&'static str>,
    pub(crate) direct: std::collections::BTreeSet<&'static str>,
    pub(crate) scoped: std::collections::BTreeSet<&'static str>,
    pub(crate) suites: &'static [crate::registry::Suite],
    pub(crate) groups: Vec<Group>,
    pub(crate) reviews: Vec<(&'static str, &'static str)>,
    pub(crate) defaults: Vec<DefaultBinding>,
    pub(crate) protected_global: Vec<&'static [&'static str]>,
    pub(crate) deadlines: Vec<(&'static str, &'static str, u64)>,
    pub(crate) stream_callbacks: std::collections::BTreeMap<&'static str, (&'static str, usize)>,
    invalidations: std::collections::BTreeMap<&'static str, Invalidation>,
    diagnostics: Vec<(&'static str, &'static str, &'static str)>,
    interactive: Vec<(&'static str, &'static str)>,
    parallel: Vec<(&'static str, &'static str, usize)>,
    pub(crate) calls: Vec<(String, String)>,
    environment: Vec<(&'static str, &'static str)>,
    pub(crate) owners: Vec<(&'static str, Vec<&'static str>)>,
    pub(crate) builtin_only: std::collections::BTreeMap<&'static str, &'static str>,
}
impl Grants {
    /// Map successful writes to a read on the same provider and target.
    /// The distribution may suppress no-ops using its reviewed contract.
    /// This rule does not grant the consumer permission to read or subscribe.
    pub fn invalidates(
        mut self,
        read: &'static str,
        writes: &'static [&'static str],
        changed: fn(&Call, &Value) -> bool,
    ) -> Self {
        self.invalidations
            .insert(read, Invalidation { writes, changed });
        self
    }

    pub fn invalidation_target(&self, read: &str) -> bool {
        self.invalidations.contains_key(read)
    }

    pub(crate) fn changed_reads(
        &self,
        call: &Call,
        result: &Value,
    ) -> impl Iterator<Item = &'static str> {
        self.invalidations.iter().filter_map(move |(&read, rule)| {
            (rule.writes.contains(&call.capability.as_str()) && (rule.changed)(call, result))
                .then_some(read)
        })
    }

    /// A read-only inventory or diagnostic must not start legacy programs
    /// merely because their installation predates cached manifests.
    pub fn cached_manifests_only(mut self) -> Self {
        self.cached_manifests_only = true;
        self
    }

    /// Keep this implementation available to the local confirmation flow, but
    /// exclude it from timers and nested calls. Other implementations of the
    /// same capability still follow their own policies after a binding change.
    pub fn interactive_only(mut self, provider: &'static str, capability: &'static str) -> Self {
        self.interactive.push((provider, capability));
        self
    }

    pub(crate) fn can_automate(&self, provider: &str, capability: &str) -> bool {
        !self.interactive.contains(&(provider, capability))
    }

    /// Only exact, release-reviewed literals can cross a local dependency
    /// boundary. Never forward a plugin's interpolated diagnostic.
    pub fn diagnostic(
        mut self,
        provider: &'static str,
        capability: &'static str,
        message: &'static str,
    ) -> Self {
        self.diagnostics.push((provider, capability, message));
        self
    }

    pub(crate) fn reviewed_message(
        &self,
        provider: &str,
        capability: &str,
        message: &str,
    ) -> Option<&'static str> {
        self.diagnostics.iter().find_map(|&(id, cap, text)| {
            (id == provider && cap == capability && text == message).then_some(text)
        })
    }

    /// A target has durable local data owned by this entire implementation.
    /// An explicit pre-existing route has precedence over the default owner.
    pub fn target_owner(
        mut self,
        member: &'static str,
        app: &'static str,
        owner: &'static str,
    ) -> Self {
        self.target_owners.push((member, app, owner));
        self
    }
    /// This private service reads a plan and may record its provenance. Keep
    /// its v1 query contract but exclude it from callbacks and concurrent writes.
    pub fn serialized_service(mut self, id: &'static str) -> Self {
        self.serialized.insert(id);
        self
    }
    /// Only the host may address these private endpoints on a particular
    /// implementation. Ordinary plugin callbacks and bindings cannot.
    pub fn direct(mut self, id: &'static str) -> Self {
        self.direct.insert(id);
        self
    }
    /// Local operator calls and separately authorized local interfaces
    /// only. Neither a dashboard nor another plugin can inherit this access.
    pub fn scoped(mut self, operations: &[&'static str]) -> Self {
        self.scoped.extend(operations.iter().copied());
        self
    }
    pub fn suites(mut self, catalog: &'static [crate::registry::Suite]) -> Self {
        self.suites = catalog;
        self
    }
    pub fn child_timeout(
        mut self,
        caller: &'static str,
        capability: &'static str,
        seconds: u64,
    ) -> Self {
        self.deadlines
            .push((caller, capability, seconds.clamp(1, 90)));
        self
    }
    pub fn review_binding(mut self, capability: &'static str, checker: &'static str) -> Self {
        self.reviews.push((capability, checker));
        self
    }
    /// Seed one ordinary binding per member of a group on first discovery.
    /// Explicit choices, including a later unbind, always take precedence.
    pub fn default_group(mut self, initial: &'static str, group: &'static [&'static str]) -> Self {
        self.defaults.push(DefaultBinding {
            initial,
            members: group,
            application: None,
        });
        self
    }
    /// A global store cannot change hands via ordinary binding. Keep the
    /// complete family visible to clients and preserve legacy choices.
    pub fn protected_global_group(
        mut self,
        initial: &'static str,
        members: &'static [&'static str],
    ) -> Self {
        self.protected_global.push(members);
        self.global_group(members).default_group(initial, members)
    }
    /// Seed independently per application. Upgrades preserve previously
    /// selected implementations, including older wildcard bindings.
    pub fn default_application_group(
        mut self,
        initial: &'static str,
        members: &'static [&'static str],
        application: &'static str,
    ) -> Self {
        self.defaults.push(DefaultBinding {
            initial,
            members,
            application: Some(application),
        });
        self
    }
    /// A stateful family is bound atomically, including optional operations.
    /// Keep each family distinct even if one plugin owns several by default.
    pub fn own(mut self, initial: &'static str, ids: &[&'static str]) -> Self {
        self.owners.push((initial, ids.to_vec()));
        self
    }
    /// Host admission must be decided by a known bundled implementation.
    /// Preserve legacy bindings for diagnosis, but never trust another owner.
    pub fn builtin_only(mut self, owner: &'static str, ids: &[&'static str]) -> Self {
        self.builtin_only.extend(ids.iter().map(|&id| (id, owner)));
        self.own(owner, ids)
    }
    /// Reserve an independent bounded budget for one event dependency.
    /// Regular callbacks and requests without a stream keep their own limit.
    pub fn stream_callback_limit(
        mut self,
        caller: &'static str,
        dependency: &'static str,
        count: usize,
    ) -> Self {
        self.stream_callbacks
            .insert(caller, (dependency, count.min(4096)));
        self
    }
    pub fn inherit(mut self, names: &[&'static str]) -> Self {
        self.environment
            .extend(names.iter().map(|name| ("", *name)));
        self
    }
    pub fn inherit_for(mut self, id: &'static str, names: &[&'static str]) -> Self {
        self.environment
            .extend(names.iter().map(|name| (id, *name)));
        self
    }
    pub(crate) fn environment(&self, id: &str) -> Vec<&'static str> {
        self.environment
            .iter()
            .filter(|(owner, _)| owner.is_empty() || *owner == id)
            .map(|(_, key)| *key)
            .collect()
    }
    /// Explicitly permit independent, idempotent refreshes to run together.
    /// This is an additional constraint, never a grant of access on its own.
    pub fn parallel_refresh(
        mut self,
        caller: &'static str,
        capability: &'static str,
        limit: usize,
    ) -> Self {
        self.parallel.push((caller, capability, limit.min(4)));
        self
    }
    pub(crate) fn parallelism(&self, caller: &str, capability: &str) -> usize {
        self.parallel
            .iter()
            .find(|(p, c, _)| *p == caller && *c == capability)
            .map_or(0, |(_, _, limit)| *limit)
    }
    pub fn allow(mut self, caller: impl Into<String>, target: impl Into<String>) -> Self {
        self.calls.push((caller.into(), target.into()));
        self
    }
    /// Co-locate operations sharing plugin-private state. A binding on one
    /// member is expanded to all members and committed in one transaction.
    pub fn group(self, ids: &'static [&'static str]) -> Self {
        self.scoped_group(ids, Scope::Target)
    }
    /// Unscoped reads and cross-application lookups share a single catalog.
    pub fn global_group(self, ids: &'static [&'static str]) -> Self {
        self.scoped_group(ids, Scope::Global)
    }
    /// Background jobs are scheduled once per declared application.
    pub fn application_group(self, ids: &'static [&'static str]) -> Self {
        self.scoped_group(ids, Scope::Application)
    }
    fn scoped_group(mut self, members: &'static [&'static str], scope: Scope) -> Self {
        self.groups.push(Group { members, scope });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewed_messages_are_literals_specific_to_one_provider_and_service() {
        let policy = Grants::default().diagnostic("example", "sample.read", "record missing");
        let message = |id, cap, text| policy.reviewed_message(id, cap, text);
        assert_eq!(
            message("example", "sample.read", "record missing"),
            Some("record missing")
        );
        assert_eq!(
            message("example", "sample.read", "record missing: private"),
            None
        );
        assert_eq!(message("example", "sample.other", "record missing"), None);
        assert_eq!(message("other", "sample.read", "record missing"), None);
    }
}
