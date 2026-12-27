//! Stable, bounded, host-authored data only. Do not surface executable paths,
//! metadata strings, user inputs, error text or schema contents in the review.
use super::{
    trace::{Address, Trace},
    *,
};

const MAX_BYTES: usize = 192 * 1024;
const MAX_CHANGES: usize = 256;
const MAX_CHAIN: usize = 16;

#[derive(Default)]
pub(super) struct Report {
    changes: Vec<Value>,
    grants: Vec<Value>,
    counts: [usize; 4],
    authorizations: usize,
    bytes: usize,
    omitted: usize,
    limited: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    Pause,
    Resume,
    Switch,
    Change,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Switch => "switch",
            Self::Change => "change",
        }
    }
}

impl Trace<'_> {
    fn state(&self, focus: &str) -> Value {
        let mut index = self
            .failure
            .map(|_| self.steps.len() - 1)
            .or_else(|| self.steps.iter().position(|step| step.name == focus))
            .unwrap_or(0);
        let status = match self.failure {
            None => "ready",
            Some(_) if index != 0 => "waiting",
            Some("disabled") => "disabled",
            Some(_) => "unavailable",
        };
        let mut path = vec![];
        loop {
            let step = &self.steps[index];
            path.push(step);
            let Some(parent) = step.parent else { break };
            index = parent;
        }
        let length = path.len();
        let chain: Vec<_> = path
            .into_iter()
            .rev()
            .enumerate()
            .filter(|(n, _)| *n < MAX_CHAIN / 2 || length - *n <= MAX_CHAIN / 2)
            .map(|(_, step)| json!({"capability":step.name,"version":1,"plugin":step.plugin}))
            .collect();
        json!({"plugin":self.steps[0].plugin,"status":status,"reason":self.failure,
            "chain":chain,"chain_omitted":length-chain.len()})
    }
}

fn difference<'a>(old: &Trace<'a>, new: &Trace<'a>) -> Option<(Kind, &'static str, &'a str)> {
    match (old.failure, new.failure) {
        (None, Some(reason)) => Some((Kind::Pause, reason, last_capability(new))),
        (Some(reason), None) => Some((Kind::Resume, reason, last_capability(old))),
        (Some(_), Some(reason)) => {
            // An inactive candidate did not interrupt service. A selected
            // handler with a different blocker is still worth explaining.
            if old.steps[0].revision.is_none() && new.steps[0].revision.is_none()
                || old.failure == new.failure && old.steps == new.steps
            {
                return None;
            }
            Some((Kind::Change, reason, last_capability(new)))
        }
        (None, None) => {
            for (before, after) in old.steps.iter().zip(&new.steps) {
                if before.name != after.name {
                    return Some((Kind::Change, "dependencies_changed", after.name));
                }
                if before.plugin != after.plugin {
                    return Some((Kind::Switch, "provider_changed", after.name));
                }
                if before.revision != after.revision {
                    return Some((Kind::Change, "program_changed", after.name));
                }
                if before.bound != after.bound {
                    return Some((Kind::Change, "binding_changed", after.name));
                }
            }
            (old.steps.len() != new.steps.len())
                .then(|| (Kind::Change, "dependencies_changed", new.steps[0].name))
        }
    }
}

fn last_capability<'a>(trace: &Trace<'a>) -> &'a str {
    trace.steps.last().expect("a walk includes the root").name
}

impl Report {
    pub fn limit(&mut self) {
        self.limited = true;
    }

    fn room(&mut self, row: &Value) -> bool {
        let size = serde_json::to_vec(row).map_or(MAX_BYTES + 1, |v| v.len());
        if self.changes.len() + self.grants.len() >= MAX_CHANGES || self.bytes + size > MAX_BYTES {
            self.omitted += 1;
            return false;
        }
        self.bytes += size;
        true
    }

    pub fn permissions(&mut self, id: &str, old: Option<&Plugin>, new: Option<&Plugin>) {
        let old: BTreeSet<_> = old.into_iter().flat_map(|p| &p.info.grants).collect();
        let new: BTreeSet<_> = new.into_iter().flat_map(|p| &p.info.grants).collect();
        if old == new {
            return;
        }
        self.authorizations += 1;
        let added: Vec<_> = new.difference(&old).collect();
        let removed: Vec<_> = old.difference(&new).collect();
        let row = json!({"plugin":id,"added":added,"removed":removed});
        if self.room(&row) {
            self.grants.push(row);
        }
    }

    pub fn compare(&mut self, address: Address<'_>, scope: Scope, old: Trace<'_>, new: Trace<'_>) {
        let Some((kind, reason, focus)) = difference(&old, &new) else {
            return;
        };
        self.counts[kind as usize] += 1;
        let row = json!({
            "app":address.app,"instance":address.instance,"scope":scope,
            "capability":address.name,"version":1,"kind":kind.name(),"reason":reason,
            "before":old.state(focus),"after":new.state(focus)
        });
        if self.room(&row) {
            self.changes.push(row);
        }
    }

    pub fn finish(self, node: &str, digest: String) -> Value {
        let [pause, resume, switch, change] = self.counts;
        json!({"node":node,"registry_digest":digest,"changes":self.changes,"grants":self.grants,
            "omitted":self.omitted,"complete":!self.limited && self.omitted==0,
            "summary":{"pause":pause,"resume":resume,"switch":switch,"change":change,
                "authorization":self.authorizations}})
    }
}
