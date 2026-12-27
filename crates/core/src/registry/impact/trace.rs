//! A deterministic, iterative walk of the selected mandatory edges. Unlike
//! execution it inspects declarations only: a reviewed executable may not yet
//! exist at its final path, and a disabled one need not be readable at all.
use super::*;
use crate::registry::resolve::eligible;
use agentdrome_contracts::Effect;

#[derive(Clone, Copy)]
pub(super) struct Address<'a> {
    pub app: &'a str,
    pub instance: &'a str,
    pub name: &'a str,
}

#[derive(Default)]
pub(super) struct Budget(usize);

#[derive(PartialEq)]
pub(super) struct Step<'a> {
    pub name: &'a str,
    pub plugin: Option<&'a str>,
    pub revision: Option<(&'a str, Option<&'a str>)>,
    pub bound: bool,
    pub parent: Option<usize>,
}

pub(super) struct Trace<'a> {
    pub steps: Vec<Step<'a>>,
    pub failure: Option<&'static str>,
}

struct Frame<'a> {
    name: &'a str,
    provider: &'a Plugin,
    read: bool,
    index: usize,
    children: std::slice::Iter<'a, String>,
}

impl<'a> Address<'a> {
    pub fn walk(
        self,
        registry: &'a Registry,
        grants: &Grants,
        budget: &mut Budget,
    ) -> Option<Trace<'a>> {
        // Keep one cursor per ancestor, not every outstanding sibling in a
        // deep, wide graph. No declaration can grow the stack past the walk.
        let mut stack: Vec<Frame<'a>> = Vec::new();
        let mut root = Some(self.name);
        let mut active = BTreeSet::new();
        let mut complete = BTreeSet::new();
        let mut steps = Vec::new();
        let mut edges = 0;
        let mut failure = None;
        loop {
            let (name, from) = if let Some(name) = root.take() {
                (name, None)
            } else if let Some(frame) = stack.last_mut() {
                let Some(child) = frame.children.next() else {
                    active.remove(frame.name);
                    complete.insert(frame.name);
                    stack.pop();
                    continue;
                };
                (
                    child.as_str(),
                    Some((frame.provider, frame.read, frame.index)),
                )
            } else {
                break;
            };
            // Bound work across the entire preview independently from the
            // dispatch limit of 4096 mandatory edges per root.
            if budget.0 >= 32768 {
                return None;
            }
            budget.0 += 1;
            edges += usize::from(from.is_some());
            let mut req = Invoke::new(name, Value::Null).app(self.app);
            req.instance = self.instance.into();
            let mut step = Step {
                name,
                parent: from.map(|(_, _, index)| index),
                plugin: None,
                revision: None,
                bound: false,
            };
            if edges > 4096 || from.is_some() && registry.host_only(name) {
                failure = Some(if edges > 4096 { "limit" } else { "host_only" });
                steps.push(step);
                break;
            }
            let selected = match registry.resolve(&req, 1) {
                Ok(service) => service,
                Err(error) => {
                    let (reason, owner) = unavailable(registry, &req, &error.code);
                    failure = Some(reason);
                    step.plugin = owner;
                    steps.push(step);
                    break;
                }
            };
            let provider = selected.provider;
            let id = provider.id();
            step.plugin = Some(id);
            step.revision = Some((
                &provider.info.manifest.version,
                registry.installed_digest(id),
            ));
            step.bound = selected.bound();
            // Authorization belongs to an edge. Two callers can have
            // different grants to the same already visited leaf.
            if let Some((caller, read, _)) = from
                && !selected.injectable(caller, grants, read)
            {
                failure = Some("forbidden");
            } else if active.contains(name) {
                failure = Some("cycle");
            }
            if failure.is_some() {
                steps.push(step);
                break;
            }
            if complete.contains(name) {
                continue;
            }
            let parent = steps.len();
            steps.push(step);
            active.insert(name);
            stack.push(Frame {
                name,
                provider,
                read: selected.capability.effect == Effect::Read,
                index: parent,
                children: selected.capability.inject.iter(),
            });
        }
        Some(Trace { steps, failure })
    }
}

fn unavailable<'a>(
    registry: &'a Registry,
    req: &Invoke,
    code: &str,
) -> (&'static str, Option<&'a str>) {
    if code == "ambiguous" {
        return ("ambiguous", None);
    }
    if code == "forbidden" {
        return ("forbidden", None);
    }
    let group = registry.group(&req.capability);
    let owner = match registry.owner(req, group) {
        Ok(Some(id)) => match registry.plugins.get(id) {
            Some(plugin) => plugin,
            None => return ("missing_plugin", Some(id)),
        },
        Ok(None) => {
            let mut applicable = registry.plugins.values().filter(|p| p.supports(req));
            let Some(only) = applicable.next() else {
                return ("missing", None);
            };
            if applicable.next().is_some() {
                return ("missing", None);
            }
            only
        }
        Err(_) => return ("unavailable", None),
    };
    let reason = eligible(owner, req, 1, group)
        .err()
        .unwrap_or("unavailable");
    (reason, Some(owner.id()))
}
