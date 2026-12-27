//! Validate only mandatory edges of the single selected implementation.
//! Optional callbacks still resolve and authorize at their point of use.
use super::{Plugin, Registry, Service};
use crate::{Grants, registry::Lease};
use agentdrome_contracts::{Call, Capability, Effect, ExecutionKind, Invoke, Visibility};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub node: &'a str,
    pub app: &'a str,
    pub instance: &'a str,
}

impl<'a> From<&'a Call> for Target<'a> {
    fn from(call: &'a Call) -> Self {
        Self {
            node: &call.local_node,
            app: &call.app,
            instance: &call.instance,
        }
    }
}

#[derive(Debug, Serialize)]
struct Point {
    node: String,
    app: String,
    instance: String,
    plugin: Option<String>,
    capability: String,
    version: u16,
}

impl Target<'_> {
    fn point(self, plugin: Option<&str>, capability: &str, version: u16) -> Point {
        Point {
            node: self.node.into(),
            app: self.app.into(),
            instance: self.instance.into(),
            plugin: plugin.map(str::to_owned),
            capability: capability.into(),
            version,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Waiting {
    pub reason: &'static str,
    chain: Vec<Point>,
}

struct Frame<'a> {
    plugin: &'a Plugin,
    capability: &'a Capability,
    next: usize,
}

impl<'a> Frame<'a> {
    fn new(plugin: &'a Plugin, capability: &'a Capability) -> Self {
        Self {
            plugin,
            capability,
            next: 0,
        }
    }

    fn key(&self) -> (&'a str, &'a str, u16) {
        (
            self.plugin.id(),
            &self.capability.id,
            self.capability.version,
        )
    }
}

impl Service<'_> {
    pub(in crate::registry) fn injectable(
        &self,
        caller: &Plugin,
        grants: &Grants,
        read: bool,
    ) -> bool {
        self.authorized(caller, grants) && (!read || self.capability.effect == Effect::Read)
    }

    /// This grant check is shared by dependency projection and dispatch.
    /// Declaration, host-only operations and the current phase are checked
    /// separately. Preview may inspect a granted dependency but never write.
    pub(crate) fn authorized(&self, caller: &Plugin, grants: &Grants) -> bool {
        let cap = self.capability;
        grants.can_automate(self.provider.id(), &cap.id)
            && ((cap.visibility == Visibility::Public && cap.effect == Effect::Read)
                || caller.info.grants.contains(&cap.id))
    }
}

impl Registry {
    /// This walk is iterative. A wide graph and a long chain both have a
    /// finite work budget, independent of the maximum callback stack depth.
    /// Only failed local diagnostics allocate a full path of service keys.
    pub(crate) fn check_injected<'a>(
        &'a self,
        grants: &Grants,
        target: Target<'_>,
        root: &'a Plugin,
        cap: &'a Capability,
        ancestors: &[String],
        lease: Option<&Lease>,
    ) -> Result<Vec<(&'a Plugin, &'a Capability)>, Waiting> {
        // Collect in dependency order, but never activate a worker until
        // the entire graph, including every incoming grant, has passed.
        let mut scripts = Vec::new();
        self.walk_injected(grants, target, (root, cap), ancestors, lease, |p, c| {
            if c.id != cap.id && p.info.execution == Some(ExecutionKind::Cordis) {
                scripts.push((p, c));
            }
            true
        })?;
        Ok(scripts)
    }

    /// Visit verified capabilities in postorder, including the root.
    /// Resident views can require an acknowledgement for each exact scope.
    pub(in crate::registry) fn walk_injected<'a>(
        &'a self,
        grants: &Grants,
        target: Target<'_>,
        (root, cap): (&'a Plugin, &'a Capability),
        ancestors: &[String],
        lease: Option<&Lease>,
        mut available: impl FnMut(&'a Plugin, &'a Capability) -> bool,
    ) -> Result<(), Waiting> {
        if cap.inject.is_empty() {
            return available(root, cap).then_some(()).ok_or_else(|| Waiting {
                reason: "waiting",
                chain: vec![target.point(Some(root.id()), &cap.id, cap.version)],
            });
        }
        let initial = Frame::new(root, cap);
        let mut path = BTreeSet::from([initial.key()]);
        let mut checked = BTreeSet::new();
        let mut verified = BTreeSet::new();
        let mut stack = vec![initial];
        let mut remaining = 4096usize;
        while let Some(frame) = stack.last_mut() {
            let Some(name) = frame.capability.inject.get(frame.next) else {
                if !available(frame.plugin, frame.capability) {
                    return Err(Waiting {
                        reason: "waiting",
                        chain: stack
                            .iter()
                            .map(|frame| {
                                let (id, name, version) = frame.key();
                                target.point(Some(id), name, version)
                            })
                            .collect(),
                    });
                }
                let key = frame.key();
                path.remove(&key);
                checked.insert(key);
                stack.pop();
                continue;
            };
            frame.next += 1;
            let caller = frame.plugin;
            let read = frame.capability.effect == Effect::Read;
            let fail = |reason, plugin: Option<&str>| {
                let mut chain: Vec<_> = stack
                    .iter()
                    .map(|frame| {
                        let (id, capability, version) = frame.key();
                        target.point(Some(id), capability, version)
                    })
                    .collect();
                chain.push(target.point(plugin, name, 1));
                Waiting { reason, chain }
            };
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| fail("limit", None))?;
            // The declaration is already checked against requires during
            // registration. No grant can expose a host-only endpoint.
            if self.host_only(name) {
                return Err(fail("host_only", None));
            }
            let mut req = Invoke::new(name, Value::Null).app(target.app);
            req.instance = target.instance.into();
            let service = self.resolve(&req, 1).map_err(|fault| {
                let owner = self.owner(&req, self.group(name)).ok().flatten();
                let reason = match fault.code.as_str() {
                    "ambiguous" => "ambiguous",
                    "forbidden" => "forbidden",
                    _ => "missing",
                };
                fail(reason, owner)
            })?;
            let id = service.provider.id();
            // Check *each edge* before consulting the completed set. Two
            // consumers in a diamond can have different grants to the leaf.
            if !service.injectable(caller, grants, read) {
                return Err(fail("forbidden", Some(id)));
            }
            let child = Frame::new(service.provider, service.capability);
            let key = child.key();
            if ancestors.contains(name) || path.contains(&key) {
                return Err(fail("cycle", Some(id)));
            }
            if checked.contains(&key) {
                continue;
            }
            let first = verified.insert(id);
            if first && let Some(lease) = lease {
                lease.include(id).map_err(|_| fail("forbidden", Some(id)))?;
            }
            // A native file is identical for every capability. A linked
            // handler can be disabled for just one capability.
            if (first || service.provider.info.execution == Some(ExecutionKind::Builtin))
                && self
                    .verify_service(service.provider, &service.capability.id)
                    .is_err()
            {
                return Err(fail("missing", Some(id)));
            }
            path.insert(key);
            stack.push(child);
        }
        Ok(())
    }
}
