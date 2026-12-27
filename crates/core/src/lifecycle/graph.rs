//! A host observes concrete target addresses, never a Cartesian product of
//! wildcard manifests. Missing addresses remain watch points, not providers.
use super::ServiceKey;
use agentdrome_contracts::Invoke;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Weak},
};

#[cfg(test)]
mod tests;

const MAX_ROOTS: usize = 512;
const MAX_VERTICES: usize = 4096;
const MAX_EDGES: usize = 16384;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Address {
    pub node: String,
    pub app: String,
    pub instance: String,
    pub capability: String,
    pub version: u16,
}

impl Address {
    pub fn dependency(&self, capability: &str) -> Self {
        Self {
            capability: capability.into(),
            version: 1,
            ..self.clone()
        }
    }

    pub fn request(&self) -> Invoke {
        let mut req = Invoke::new(&self.capability, Value::Null).app(&self.app);
        req.instance.clone_from(&self.instance);
        req
    }
}

impl ServiceKey {
    pub(crate) fn address(&self) -> Address {
        Address {
            node: self.node.clone(),
            app: self.app.clone(),
            instance: self.instance.clone(),
            capability: self.capability.clone(),
            version: self.version,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Projection {
    pub selected: Option<ServiceKey>,
    pub revision: Option<String>,
    // Losing an optional grant also retires resident effects. Do not
    // restore them simply because the grant is later added back.
    pub withdrawal: u64,
    pub dependencies: BTreeSet<Address>,
    pub allowed: bool,
}

#[derive(Clone, Debug)]
struct Vertex {
    view: Projection,
    ready: bool,
    generation: u64,
}

type Vertices = BTreeMap<Address, Vertex>;
type Links = BTreeMap<Address, BTreeSet<Address>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub key: ServiceKey,
    pub generation: u64,
    pub ready: bool,
}

#[derive(Default)]
struct Watches {
    count: usize,
    // No guard owns the marker. Replacing it immediately invalidates even
    // notifications already queued for the old activation.
    marker: Arc<()>,
}

#[derive(Default)]
pub(super) struct Graph {
    roots: VecDeque<Address>,
    // A read-only diagnostic may rotate the observation cache but must
    // never evict a resident subscription, task or worker with it.
    resident: BTreeSet<Address>,
    // Optional dependencies are not hard edges. Hold a bounded watch on
    // each subscribed address even while no implementation is available.
    watches: BTreeMap<Address, Watches>,
    vertices: Vertices,
    parents: Links,
    epoch: u64,
    // A service can leave the bounded working set and be mounted again
    // without a configuration edit. Never reuse its activation number.
    serial: u64,
}

impl Graph {
    pub fn watch(&mut self, address: &Address, epoch: u64) -> bool {
        if self.epoch != epoch || !self.vertices.contains_key(address) {
            return false;
        }
        self.watches.entry(address.clone()).or_default().count += 1;
        true
    }

    pub fn unwatch(&mut self, address: &Address) {
        let watches = self.watches.get_mut(address).expect("live watch");
        watches.count -= 1;
        if watches.count == 0 {
            self.watches.remove(address);
        }
    }

    pub fn watched_activation(&self, key: &ServiceKey, generation: u64) -> Option<Weak<()>> {
        if !self.ready(key, generation) {
            return None;
        }
        self.watches
            .get(&key.address())
            .map(|w| Arc::downgrade(&w.marker))
    }

    pub fn retain(&mut self, key: &ServiceKey) {
        self.resident.insert(key.address());
    }

    pub fn ready(&self, key: &ServiceKey, generation: u64) -> bool {
        self.vertices.get(&key.address()).is_some_and(|vertex| {
            vertex.ready
                && vertex.generation == generation
                && vertex.view.selected.as_ref() == Some(key)
        })
    }

    pub fn generation(&self, key: &ServiceKey, epoch: u64) -> Option<u64> {
        let vertex = self.vertices.get(&key.address())?;
        (epoch == self.epoch
            && vertex
                .view
                .selected
                .as_ref()
                .is_none_or(|owner| owner == key))
        .then_some(vertex.generation)
    }

    pub fn observe(
        &mut self,
        root: Address,
        epoch: u64,
        resolve: impl Fn(&Address) -> Projection,
    ) -> Vec<Change> {
        if epoch < self.epoch {
            // An older snapshot can still finish its call, but cannot
            // republish an implementation replaced by a later commit.
            return Vec::new();
        }
        self.epoch = epoch;
        if self.roots.contains(&root) {
            return Vec::new();
        }
        self.roots.push_back(root.clone());
        let evicted = (self.roots.len() > MAX_ROOTS).then(|| self.roots.pop_front().unwrap());
        if self.vertices.contains_key(&root) && evicted.is_none() {
            return Vec::new();
        }
        let Some(next) = self.project(&BTreeSet::from([root]), resolve) else {
            // One oversized request must not evict unrelated working services.
            self.roots.pop_back();
            if let Some(previous) = evicted {
                self.roots.push_front(previous);
            }
            return Vec::new();
        };
        self.publish(next)
    }

    pub fn update(
        &mut self,
        epoch: u64,
        affected: impl Fn(&Address, &Projection) -> bool,
        resolve: impl Fn(&Address) -> Projection,
    ) -> Vec<Change> {
        if epoch <= self.epoch {
            return Vec::new();
        }
        self.epoch = epoch;
        let mut dirty = BTreeSet::new();
        let mut queue: VecDeque<_> = self
            .vertices
            .iter()
            .filter(|(addr, vertex)| affected(addr, &vertex.view))
            .map(|(addr, _)| addr.clone())
            .collect();
        while let Some(addr) = queue.pop_front() {
            if dirty.insert(addr.clone())
                && let Some(parents) = self.parents.get(&addr)
            {
                queue.extend(parents.iter().cloned());
            }
        }
        if dirty.is_empty() {
            return Vec::new();
        }
        let next = self.project(&dirty, resolve).unwrap_or_else(|| {
            // A changed graph that exceeds its budget must retire the
            // impacted services. Removing those edges is always bounded by
            // the previous graph, and keeps every unaffected root online.
            self.project(&dirty, |_| Projection::default())
                .expect("smaller graph")
        });
        self.publish(next)
    }

    fn project(
        &self,
        dirty: &BTreeSet<Address>,
        resolve: impl Fn(&Address) -> Projection,
    ) -> Option<Vertices> {
        // Reuse unchanged selections. Only the reverse closure of changes
        // and newly reached dependencies consult the resolver.
        let mut next = Vertices::new();
        let mut queue = self.roots.clone();
        queue.extend(self.resident.iter().cloned());
        queue.extend(self.watches.keys().cloned());
        let mut edges = 0usize;
        while let Some(addr) = queue.pop_front() {
            if next.contains_key(&addr) {
                continue;
            }
            let vertex = match self.vertices.get(&addr) {
                Some(old) if !dirty.contains(&addr) => old.clone(),
                _ => Vertex {
                    view: resolve(&addr),
                    ready: false,
                    generation: 0,
                },
            };
            edges += vertex.view.dependencies.len();
            if next.len() >= MAX_VERTICES || edges > MAX_EDGES {
                return None;
            }
            queue.extend(vertex.view.dependencies.iter().cloned());
            next.insert(addr, vertex);
        }

        Some(next)
    }

    fn publish(&mut self, mut next: Vertices) -> Vec<Change> {
        let (activation, parents) = topology(&next);
        self.serial = self
            .serial
            .checked_add(1)
            .expect("activation generation exhausted");
        let mut changed = BTreeSet::new();
        for (addr, vertex) in &mut next {
            if let Some(old) = self.vertices.get(addr)
                && old.view == vertex.view
            {
                vertex.generation = old.generation;
            } else {
                changed.insert(addr.clone());
            }
            // Anything not visited below is cyclic or requires a cycle.
            vertex.ready = false;
        }
        for addr in &activation {
            let view = &next[addr].view;
            let ready = view.allowed
                && view.selected.is_some()
                && view.dependencies.iter().all(|dep| next[dep].ready);
            let renew = changed.contains(addr)
                || view.dependencies.iter().any(|dep| changed.contains(dep))
                || self
                    .vertices
                    .get(addr)
                    .is_some_and(|old| old.ready != ready);
            let vertex = next.get_mut(addr).unwrap();
            vertex.ready = ready;
            if renew {
                changed.insert(addr.clone());
            }
        }

        for (addr, vertex) in &mut next {
            if changed.contains(addr)
                || self
                    .vertices
                    .get(addr)
                    .is_some_and(|old| old.ready != vertex.ready)
            {
                vertex.generation = self.serial;
            }
        }

        // Withdraw using the previous graph. A removed edge cannot order
        // the teardown of its own consumer in the new graph.
        let (retirement, _) = topology(&self.vertices);
        let mut changes = Vec::new();
        for addr in retirement.iter().rev() {
            let old = &self.vertices[addr];
            if old.ready
                && next
                    .get(addr)
                    .is_none_or(|v| !v.ready || changed.contains(addr))
            {
                if let Some(watches) = self.watches.get_mut(addr) {
                    watches.marker = Arc::new(());
                }
                changes.push(old.change(false));
                self.resident.remove(addr);
            }
        }
        for addr in activation {
            let vertex = &next[&addr];
            if vertex.ready && changed.contains(&addr) {
                changes.push(vertex.change(true));
            }
        }
        self.vertices = next;
        self.parents = parents;
        changes
    }
}

impl Vertex {
    fn change(&self, ready: bool) -> Change {
        Change {
            key: self.view.selected.clone().expect("ready service"),
            generation: self.generation,
            ready,
        }
    }
}

/// Kahn's algorithm leaves cycles and their downstream consumers unready.
/// Stable address ordering makes independent providers deterministic.
fn topology(vertices: &Vertices) -> (Vec<Address>, Links) {
    let mut parents = Links::new();
    let mut degree = BTreeMap::new();
    let mut free = BTreeSet::new();
    for (addr, vertex) in vertices {
        let deps = &vertex.view.dependencies;
        if deps.is_empty() {
            free.insert(addr.clone());
        }
        degree.insert(addr, deps.len());
        for dep in deps {
            parents.entry(dep.clone()).or_default().insert(addr.clone());
        }
    }
    let mut order = Vec::new();
    while let Some(addr) = free.pop_first() {
        if let Some(consumers) = parents.get(&addr) {
            for consumer in consumers {
                let count = degree.get_mut(consumer).unwrap();
                *count -= 1;
                if *count == 0 {
                    free.insert(consumer.clone());
                }
            }
        }
        order.push(addr);
    }
    (order, parents)
}
