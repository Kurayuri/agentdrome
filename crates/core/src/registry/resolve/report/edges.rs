//! Describe mandatory service relationships in one pinned registry. Do not
//! enumerate other targets, expand optional callbacks or start a provider.
use super::super::{Registry, Service, Target};
use crate::Grants;
use agentdrome_contracts::{Effect, ExecutionKind, Invoke, Outcome};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_EDGES: usize = 256;
// Bound graph exploration separately from the smaller wire projection.
const MAX_WALK: usize = 4096;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Dependencies,
    Consumers,
}
type Key<'a> = (&'a str, u16);

#[derive(Serialize)]
struct Point<'a> {
    node: &'a str,
    app: &'a str,
    instance: &'a str,
    plugin: Option<&'a str>,
    capability: &'a str,
    version: u16,
}

#[derive(Serialize)]
pub(super) struct Edge<'a> {
    consumer: Point<'a>,
    provider: Point<'a>,
    reason: Option<&'static str>,
}

struct View<'a> {
    registry: &'a Registry,
    grants: &'a Grants,
    receipts: &'a super::Receipts,
    target: Target<'a>,
    verified: BTreeMap<(&'a str, &'a str), bool>,
    seen: BTreeSet<(Key<'a>, Key<'a>)>,
    edges: Vec<Edge<'a>>,
    overflow: usize,
}

pub(super) fn report<'a>(
    registry: &'a Registry,
    grants: &'a Grants,
    node: &'a str,
    req: &'a Invoke,
    version: u16,
    receipts: &'a super::Receipts,
) -> (Vec<Edge<'a>>, usize) {
    let mut view = View {
        registry,
        grants,
        receipts,
        target: Target {
            node,
            app: &req.app,
            instance: &req.instance,
        },
        verified: BTreeMap::new(),
        seen: BTreeSet::new(),
        edges: Vec::new(),
        overflow: 0,
    };
    let root = (req.capability.as_str(), version);
    view.walk(root, Direction::Dependencies);
    // Inject declarations request v1, regardless of the consumer's own
    // version. A query for a different contract must never inherit them.
    if version == 1 {
        view.walk(root, Direction::Consumers);
    }
    let omitted = view.overflow + view.seen.len() - view.edges.len();
    (view.edges, omitted)
}

type Links<'a> = Box<dyn Iterator<Item = Key<'a>> + 'a>;

fn request(target: Target<'_>, capability: &str) -> Invoke {
    let mut req = Invoke::new(capability, Value::Null).app(target.app);
    req.instance = target.instance.to_owned();
    req
}

impl<'a> View<'a> {
    fn resolve(&self, key: Key<'_>) -> Outcome<Service<'a>> {
        self.registry.resolve(&request(self.target, key.0), key.1)
    }

    fn available(&mut self, service: &Service<'a>) -> bool {
        let plugin = service.provider;
        let cap = service.capability.id.as_str();
        let key = match plugin.info.execution {
            Some(ExecutionKind::ProcessV1) => (plugin.id(), ""),
            _ => (plugin.id(), cap),
        };
        *self
            .verified
            .entry(key)
            .or_insert_with(|| self.registry.verify_service(plugin, cap).is_ok())
    }

    fn point(&self, key: Key<'a>, plugin: Option<&'a str>) -> Point<'a> {
        Point {
            node: self.target.node,
            app: self.target.app,
            instance: self.target.instance,
            plugin,
            capability: key.0,
            version: key.1,
        }
    }

    fn provider(
        &mut self,
        caller: &Service<'a>,
        key: Key<'a>,
    ) -> (Point<'a>, Option<&'static str>) {
        if self.registry.host_only(key.0) {
            return (self.point(key, None), Some("host_only"));
        }
        let service = match self.resolve(key) {
            Ok(service) => service,
            Err(fault) => {
                let owner = self
                    .registry
                    .owner(&request(self.target, key.0), self.registry.group(key.0))
                    .ok()
                    .flatten();
                let reason = match fault.code.as_str() {
                    "ambiguous" => "ambiguous",
                    "forbidden" => "forbidden",
                    _ if owner
                        .and_then(|id| self.registry.plugins.get(id))
                        .and_then(|p| p.info.manifest.find(key.0))
                        .is_some_and(|cap| cap.version != key.1) =>
                    {
                        "version_mismatch"
                    }
                    _ => "missing",
                };
                return (self.point(key, owner), Some(reason));
            }
        };
        let read = caller.capability.effect == Effect::Read;
        let reason = if !service.injectable(caller.provider, self.grants, read) {
            Some("forbidden")
        } else if !self.available(&service) {
            Some("missing")
        } else if !self.receipts.ready(service.provider, service.capability) {
            Some("waiting")
        } else {
            None
        };
        (self.point(key, Some(service.provider.id())), reason)
    }

    // Keep only the iterators on the current path. In particular, querying
    // an unrelated service must not duplicate every installed inject list.
    fn adjacent(&self, key: Key<'a>, direction: Direction) -> Links<'a> {
        if direction == Direction::Dependencies {
            let Ok(service) = self.resolve(key) else {
                return Box::new(std::iter::empty());
            };
            return Box::new(service.capability.inject.iter().map(|id| (id.as_str(), 1)));
        }
        if key.1 != 1 {
            return Box::new(std::iter::empty());
        }
        let registry = self.registry;
        let target = self.target;
        Box::new(registry.plugins.values().flat_map(move |plugin| {
            plugin
                .info
                .manifest
                .capabilities
                .iter()
                .filter_map(move |cap| {
                    if !cap.inject.iter().any(|name| name == key.0) {
                        return None;
                    }
                    // A shadowed implementation is not an active consumer.
                    let selected = registry
                        .resolve(&request(target, &cap.id), cap.version)
                        .ok()?;
                    (selected.provider.id() == plugin.id())
                        .then_some((cap.id.as_str(), cap.version))
                })
        }))
    }

    // Walk the two directions independently. Switching direction at an
    // intermediate service would disclose siblings unrelated to the query.
    fn walk(&mut self, root: Key<'a>, direction: Direction) {
        // A blocked consumer still has upstream users. It starts a new
        // path segment: a denied link cannot close an executable cycle.
        let mut path = BTreeMap::from([(root, 0usize)]);
        let mut visited = BTreeSet::from([root]);
        let mut stack = vec![(root, self.adjacent(root, direction), 0usize)];
        while let Some((key, links, segment)) = stack.last_mut() {
            let Some(next) = links.next() else {
                path.remove(key);
                stack.pop();
                continue;
            };
            let (from, to) = if direction == Direction::Consumers {
                (next, *key)
            } else {
                (*key, next)
            };
            if self.seen.len() >= MAX_WALK {
                self.overflow += usize::from(!self.seen.contains(&(from, to)));
                continue;
            }
            let Ok(caller) = self.resolve(from) else {
                continue;
            };
            if !self.available(&caller) {
                continue;
            }
            let (provider, mut reason) = self.provider(&caller, to);
            if reason.is_none() && path.get(&next) == Some(segment) {
                reason = Some("cycle");
            }
            if self.seen.insert((from, to)) && self.edges.len() < MAX_EDGES {
                self.edges.push(Edge {
                    consumer: self.point(from, Some(caller.provider.id())),
                    provider,
                    reason,
                });
            }
            // Never descend into the dependencies of a failed provider.
            if (direction == Direction::Consumers || reason.is_none()) && visited.insert(next) {
                let segment = *segment + usize::from(reason.is_some());
                path.insert(next, segment);
                stack.push((next, self.adjacent(next, direction), segment));
            }
        }
    }
}
