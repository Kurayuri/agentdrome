//! Versioned, transport-independent vocabulary. No product logic belongs here.
mod navigation;
pub use navigation::NavigationEntry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PROTOCOL: u16 = 1;
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn valid_id(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Write,
    Refresh,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Public,
    Local,
    Private,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Query,
    Preview,
    Apply,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Standalone,
    Node,
    Hub,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub online: bool,
    pub last_seen: i64,
}

fn v1() -> u16 {
    1
}
fn object() -> Value {
    json!({"type":"object"})
}
fn empty() -> Value {
    json!({})
}
fn default_instance() -> String {
    "default".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Capability {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "v1")]
    pub version: u16,
    pub effect: Effect,
    #[serde(default = "object")]
    pub input_schema: Value,
    #[serde(default = "empty")]
    pub output_schema: Value,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub presentation: String,
    /// Services required by this capability. Each must also be in Manifest::requires.
    /// Resolving a service never grants permission to invoke it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inject: Vec<String>,
}

impl Capability {
    pub fn new(id: impl Into<String>, title: impl Into<String>, effect: Effect) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            effect,
            description: String::new(),
            version: 1,
            input_schema: object(),
            output_schema: empty(),
            visibility: Visibility::Public,
            resource: String::new(),
            presentation: String::new(),
            inject: vec![],
        }
    }
    pub fn input(mut self, v: Value) -> Self {
        self.input_schema = v;
        self
    }
    pub fn output(mut self, v: Value) -> Self {
        self.output_schema = v;
        self
    }
    pub fn description(mut self, v: impl Into<String>) -> Self {
        self.description = v.into();
        self
    }
    pub fn resource(mut self, v: impl Into<String>) -> Self {
        self.resource = v.into();
        self
    }
    pub fn presentation(mut self, v: impl Into<String>) -> Self {
        self.presentation = v.into();
        self
    }
    pub fn visibility(mut self, v: Visibility) -> Self {
        self.visibility = v;
        self
    }
    pub fn inject(mut self, id: impl Into<String>) -> Self {
        self.inject.push(id.into());
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub protocol: u16,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub instances: Vec<String>,
    pub capabilities: Vec<Capability>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub navigation: Vec<NavigationEntry>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

impl Manifest {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            protocol: PROTOCOL,
            apps: vec![],
            instances: vec![],
            capabilities: vec![],
            navigation: vec![],
            requires: vec![],
            permissions: vec![],
        }
    }
    pub fn app(mut self, v: impl Into<String>) -> Self {
        self.apps.push(v.into());
        self
    }
    pub fn instance(mut self, v: impl Into<String>) -> Self {
        self.instances.push(v.into());
        self
    }
    pub fn version(mut self, v: impl Into<String>) -> Self {
        self.version = v.into();
        self
    }
    pub fn capability(mut self, v: Capability) -> Self {
        self.capabilities.push(v);
        self
    }
    pub fn navigation(mut self, entry: NavigationEntry) -> Self {
        self.navigation.push(entry);
        self
    }
    pub fn requires(mut self, v: impl Into<String>) -> Self {
        self.requires.push(v.into());
        self
    }
    pub fn permission(mut self, v: impl Into<String>) -> Self {
        self.permissions.push(v.into());
        self
    }
    pub fn find(&self, id: &str) -> Option<&Capability> {
        self.capabilities.iter().find(|c| c.id == id)
    }
}

/// Host-issued projections for diagnostics. A remote snapshot (including its
/// legacy builtin bit) never grants authority to a local implementation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginSource {
    Distribution,
    Installed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    ProcessV1,
    Builtin,
    Cordis,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInfo {
    pub manifest: Manifest,
    pub builtin: bool,
    /// The installed release that owns this component, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PluginSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionKind>,
    pub enabled: bool,
    pub status: String,
    #[serde(default)]
    pub grants: Vec<String>,
    #[serde(default)]
    pub missing_grants: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub capability: String,
    pub plugin: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub instance: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BindingScope {
    Global,
    Application,
    Target,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BindingGroup {
    pub scope: BindingScope,
    pub members: Vec<String>,
    /// Fallback routes for targets that own persistent state. An explicit
    /// binding wins. A null owner is unavailable on this discovery interface.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub target_owners: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// A routing snapshot revision on this node, distinct from a running
    /// worker or a particular capability's activation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_generation: Option<u64>,
    /// Set by the serving application. Older hosts do not publish a version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_version: Option<String>,
    /// Local callers can pin forms to the selected implementation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_expected_plugin: Option<bool>,
    /// Host-projected service health. A missing value means not reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_transfer: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suites: Vec<Value>,
    pub node: Node,
    pub nodes: Vec<Node>,
    pub plugins: Vec<PluginInfo>,
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub groups: Vec<BindingGroup>,
}

impl Snapshot {
    /// Discovery metadata must use the same visibility as the operations
    /// themselves, including references to them in bindings and groups.
    pub fn retain_public(&mut self) {
        self.supports_expected_plugin = None;
        // Operational history requires an explicit, authorized host read.
        self.service = None;
        self.requires_transfer.clear();
        self.suites.clear();
        let public = self
            .plugins
            .iter()
            .flat_map(|p| &p.manifest.capabilities)
            .filter(|c| c.visibility == Visibility::Public)
            .map(|c| c.id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        for p in &mut self.plugins {
            p.grants.clear();
            p.missing_grants.clear();
            p.manifest
                .capabilities
                .retain(|c| c.visibility == Visibility::Public);
            p.manifest
                .navigation
                .retain(|entry| entry.valid_for(&p.manifest.capabilities));
            p.manifest.requires.retain(|id| public.contains(id));
            for capability in &mut p.manifest.capabilities {
                capability.inject.retain(|id| public.contains(id));
            }
            if p.error.is_some() {
                p.error = Some("请在目标节点查看插件诊断".into());
            }
        }
        self.bindings.retain(|b| public.contains(&b.capability));
        self.groups.retain_mut(|group| {
            group.members.retain(|id| public.contains(id));
            // Only disclose applications offered for a public group member.
            // If an alternative is public but the actual owner is not, keep
            // the target blocked without revealing the private owner's ID.
            group.target_owners.retain(|app, owner| {
                let mut public_app = false;
                let mut public_owner = false;
                for plugin in &self.plugins {
                    let manifest = &plugin.manifest;
                    if !manifest
                        .capabilities
                        .iter()
                        .any(|c| group.members.contains(&c.id))
                    {
                        continue;
                    }
                    let listed = manifest.apps.contains(app);
                    public_app |= listed;
                    if owner.as_ref() == Some(&manifest.id) && (listed || manifest.apps.is_empty())
                    {
                        public_owner = true;
                    }
                }
                if !public_owner {
                    *owner = None;
                }
                public_app
            });
            !group.members.is_empty()
        });
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invoke {
    /// Optional precondition, never a selector. Refuse to send the input to a
    /// different implementation if a local form outlives its binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_plugin: Option<String>,
    #[serde(default)]
    pub node: String,
    pub capability: String,
    #[serde(default)]
    pub app: String,
    #[serde(default = "default_instance")]
    pub instance: String,
    #[serde(default = "empty")]
    pub input: Value,
}
impl Invoke {
    pub fn new(capability: impl Into<String>, input: Value) -> Self {
        Self {
            node: String::new(),
            expected_plugin: None,
            capability: capability.into(),
            app: String::new(),
            instance: default_instance(),
            input,
        }
    }
    pub fn app(mut self, app: impl Into<String>) -> Self {
        self.app = app.into();
        self
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirm {
    #[serde(default)]
    pub node: String,
    pub operation_id: String,
}

/// Only the host may build a Call. In particular the principal, phase, and preview
/// are never taken directly from an HTTP body.
#[derive(Clone, Serialize, Deserialize)]
pub struct Call {
    /// Owning host identity. Unlike node, this never denotes an upstream peer.
    /// Empty on hosts without this extension. Never infer authority from that.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_node: String,
    pub capability: String,
    pub node: String,
    /// Pinned peer identity for routing durable outboxes. Only a paired node
    /// receives this value, and it remains stable while the hub is offline.
    #[serde(default)]
    pub hub_id: Option<String>,
    pub app: String,
    pub instance: String,
    pub input: Value,
    pub phase: Phase,
    #[serde(default)]
    pub preview: Option<Value>,
    #[serde(default)]
    pub role: Role,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Reply {
    pub status: String,
    pub result: Value,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub operation_id: Option<String>,
}
impl Reply {
    pub fn ok(result: Value) -> Self {
        Self {
            status: "ok".into(),
            result,
            operation_id: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Fault {
    pub code: String,
    pub message: String,
}
impl Fault {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}
pub type Outcome<T> = Result<T, Fault>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Audit {
    pub id: String,
    /// Public correlation id. This is deliberately not the confirmation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    pub at: i64,
    pub capability: String,
    pub app: String,
    pub instance: String,
    pub plugin: String,
    pub status: String,
    pub message: String,
}

/// Stable, ordered transport receipt. The serialized payload is itself a
/// string in the digest tuple, for compatibility with previously staged data.
pub fn delivery_digest(
    node: &str,
    app: &str,
    lane: &str,
    destination: &str,
    id: i64,
    payload: &str,
) -> serde_json::Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(&(node, app, lane, destination, id, payload))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_injection_preserves_v1_manifests_and_requires_explicit_declarations() {
        let legacy = json!({
            "id":"brief","name":"Brief","version":"1.2.3","protocol":1,
            "description":"","apps":[],"instances":[],"requires":["usage.read"],"permissions":[],
            "capabilities":[{
                "id":"brief.show","title":"Show","description":"","version":1,"effect":"read",
                "input_schema":{"type":"object"},"output_schema":{},"visibility":"public",
                "resource":"","presentation":""
            }]
        });
        let mut manifest: Manifest = serde_json::from_value(legacy.clone()).unwrap();
        assert!(manifest.capabilities[0].inject.is_empty());
        assert_eq!(json!(manifest), legacy);
        let mut explicit = legacy.clone();
        explicit["capabilities"][0]["inject"] = json!([]);
        assert_eq!(
            serde_json::from_value::<Manifest>(explicit).unwrap(),
            manifest
        );
        for invalid in [json!(null), json!("usage.read"), json!([42])] {
            let mut malformed = legacy.clone();
            malformed["capabilities"][0]["inject"] = invalid;
            assert!(serde_json::from_value::<Manifest>(malformed).is_err());
        }

        manifest.capabilities[0] = Capability::new("brief.show", "Show", Effect::Read)
            .inject("usage.read")
            .inject("meter.read");
        assert_eq!(manifest.requires, ["usage.read"]);
        assert_eq!(
            json!(manifest)["capabilities"][0]["inject"],
            json!(["usage.read", "meter.read"])
        );
        manifest = manifest.requires("meter.read");
        assert_eq!(
            serde_json::from_value::<Manifest>(json!(manifest)).unwrap(),
            manifest
        );
    }

    #[test]
    fn remote_groups_hide_private_members_and_accept_legacy_snapshots() {
        let mut snapshot: Snapshot = serde_json::from_value(json!({
            "node":{"id":"n","role":"hub","name":"demo","online":true,"last_seen":0},
            "nodes":[],
            "bindings":[{"capability":"read","plugin":"demo"},{"capability":"internal","plugin":"demo"}],
            "plugins":[{
                "manifest":Manifest::new("demo","Demo","").app("visible").app("blocked")
                    .capability(Capability::new("read","Read",Effect::Read)
                        .inject("internal").inject("summary").inject("edit"))
                    .capability(Capability::new("summary","Summary",Effect::Read).inject("internal"))
                    .capability(Capability::new("internal","Internal",Effect::Read).visibility(Visibility::Private))
                    .capability(Capability::new("edit","Edit",Effect::Write).visibility(Visibility::Local))
                    .navigation(NavigationEntry::new("list","List","data","list",1,&["read"]))
                    .navigation(NavigationEntry::new("edit","Edit","data","list",2,&["read","edit"]))
                    .requires("internal").requires("summary").requires("edit"),
                "builtin":false,"enabled":true,"status":"ready","error":"missing internal",
                "grants":["internal"],"missing_grants":["edit"]
            }]
        })).unwrap();
        assert!(snapshot.groups.is_empty());
        assert!(snapshot.host_version.is_none());
        assert!(json!(snapshot).get("host_version").is_none());
        snapshot.host_version = Some("1.2.3".into());
        assert!(snapshot.requires_transfer.is_empty());
        snapshot.requires_transfer = vec!["internal".into()];
        snapshot.groups = serde_json::from_value(json!([
            {"scope":"target","members":["read","internal"],"target_owners":{
                "visible":"demo", "blocked":"internal-owner", "unpublished":"demo"
            }},
            {"scope":"application","members":["edit"]}
        ]))
        .unwrap();
        // A v1 group without this optional field must retain its wire shape.
        let legacy = &snapshot.groups[1];
        assert!(legacy.target_owners.is_empty());
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("target_owners")
                .is_none()
        );
        snapshot.retain_public();
        let manifest = &snapshot.plugins[0].manifest;
        assert_eq!(manifest.requires, ["summary"]);
        assert_eq!(manifest.find("read").unwrap().inject, ["summary"]);
        assert!(
            json!(manifest.find("summary").unwrap())
                .get("inject")
                .is_none()
        );
        assert_eq!(snapshot.plugins[0].manifest.navigation.len(), 1);
        assert_eq!(snapshot.plugins[0].manifest.navigation[0].id, "list");
        assert_eq!(snapshot.host_version.as_deref(), Some("1.2.3"));
        assert_eq!(snapshot.groups.len(), 1);
        assert_eq!(snapshot.groups[0].members, ["read"]);
        assert_eq!(
            json!(snapshot.groups[0].target_owners),
            json!({"visible":"demo","blocked":null})
        );
        assert_eq!(snapshot.bindings.len(), 1);
        let encoded = serde_json::to_string(&snapshot).unwrap();
        assert!(
            !encoded.contains("internal")
                && !encoded.contains("edit")
                && !encoded.contains("unpublished")
        );
    }
    #[test]
    fn request_may_not_grant_itself_permissions() {
        let forged = json!({"capability":"x","phase":"apply","role":"hub"});
        assert!(serde_json::from_value::<Invoke>(forged).is_err());
        for name in [".", "..", "a/b", "../plugin", "", "a b", "/root"] {
            assert!(!valid_id(name))
        }
    }
}
