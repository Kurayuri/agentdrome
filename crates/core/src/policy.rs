pub(crate) use agentdrome_contracts::BindingScope as Scope;
use agentdrome_contracts::Manifest;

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
                if manifest.apps.is_empty()
                    || !manifest.instances.is_empty()
                        && !manifest.instances.iter().any(|id| id == "default") =>
            {
                Some("按应用调度的实现须声明 apps 并支持 default 实例".into())
            }
            _ => None,
        }
    }
}

/// Private calls need a host grant as well as a declared dependency.
/// Policies are provided by the application composition root.
#[derive(Default)]
pub struct Grants {
    pub(crate) groups: Vec<Group>,
    pub(crate) calls: Vec<(String, String)>,
    environment: Vec<(&'static str, &'static str)>,
    pub(crate) owners: Vec<(&'static str, &'static str)>,
}
impl Grants {
    /// A stateful family is bound atomically, including optional operations.
    pub fn own(mut self, initial: &'static str, ids: &[&'static str]) -> Self {
        self.owners.extend(ids.iter().map(|id| (*id, initial)));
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
