//! Decisions and receipts live in the host store. A model run is charged
//! and its window consumed before spawn. No failure path reissues the call.
use super::{Arm, Kind, Native, Window};
use crate::management::schedule::Lease;
use agentdrome_contracts::{Audit, Fault, Outcome, now};
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use uuid::Uuid;

const KEY: &str = "probes.v1";
const DAY: i64 = 86400;

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub config: Arm,
    pub native: Native,
    pub revision: String,
    pub pool: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Lane {
    epoch: u64,
    plan: Option<Plan>,
    checked: Option<i64>,
    attempted: Option<i64>,
    day: i64,
    runs: u32,
    reserved: u64,
    // Scoped to the verified pool, not the model name or the revision of
    // the schedule. Pausing or rearming cannot turn a used window into a new one.
    windows: BTreeMap<String, Vec<Window>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    id: String,
    kind: Kind,
    started_at: i64,
    finished_at: Option<i64>,
    status: String,
    reserved_microusd: u64,
    reason: String,
}

impl Entry {
    fn audit(&self) -> Audit {
        Audit {
            id: Uuid::new_v4().to_string(),
            operation: Some(self.id.clone()),
            at: self.finished_at.unwrap_or(self.started_at),
            app: "codex".into(),
            instance: "default".into(),
            plugin: self.kind.plugin().into(),
            capability: format!("probes.{}", self.kind.plugin()),
            status: self.status.clone(),
            message: self.reason.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    lanes: BTreeMap<Kind, Lane>,
    history: VecDeque<Entry>,
}

fn storage(_: impl Sized) -> Fault {
    Fault::new(
        "storage_error",
        "无法核实本机探测计划或执行记录，未安排新的请求。",
    )
}

impl State {
    pub fn load(store: &Store) -> Outcome<Self> {
        let mut state: Self = store.get(KEY).map_err(storage)?.unwrap_or_default();
        for (kind, lane) in &mut state.lanes {
            if lane.plan.is_some() && !Lease::valid(store, kind.lease(), lane.epoch)? {
                // Revocation suppresses admission immediately and leaves the
                // consumed windows, reservations and receipts intact.
                lane.plan = None;
            }
        }
        Ok(state)
    }

    pub fn plan(&self, kind: Kind) -> Option<&Plan> {
        self.lanes.get(&kind)?.plan.as_ref()
    }

    pub fn windows(&self, pool: &str) -> &[Window] {
        self.lanes
            .get(&Kind::Kicker)
            .and_then(|l| l.windows.get(pool))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn epoch(&self, kind: Kind) -> u64 {
        self.lanes.get(&kind).map_or(0, |l| l.epoch)
    }

    pub fn view(&self, at: i64) -> Value {
        let jobs = Kind::ALL.map(|kind| {
            let blank = Lane::default();
            let lane = self.lanes.get(&kind).unwrap_or(&blank);
            let today = at.div_euclid(DAY) == lane.day;
            json!({"kind":kind,"enabled":lane.plan.is_some(),
                "config":lane.plan.as_ref().map(|p|&p.config),
                "last_checked_at":lane.checked,"last_attempt_at":lane.attempted,
                "runs_today":if today {lane.runs} else {0},
                "reserved_microusd":if today {lane.reserved} else {0},
                "next_check_at":lane.plan.as_ref().and_then(|p|lane.checked.map(|v|v.saturating_add(i64::from(p.config.every))))})
        });
        let automatic = self.lanes.values().any(|lane| lane.plan.is_some());
        json!({"jobs":jobs,"history":self.history,"automatic":automatic,"unit":"microusd","day":"UTC"})
    }

    pub fn update(
        &mut self,
        store: &Store,
        kind: Kind,
        plan: Option<Plan>,
        at: i64,
    ) -> Outcome<()> {
        self.update_managed(store, kind, plan, at, None)
    }

    pub fn update_managed(
        &mut self,
        store: &Store,
        kind: Kind,
        plan: Option<Plan>,
        at: i64,
        lease: Option<Lease>,
    ) -> Outcome<()> {
        let lane = self.lanes.entry(kind).or_default();
        lane.epoch = lane.epoch.checked_add(1).ok_or_else(|| storage(()))?;
        let status = if plan.is_some() { "armed" } else { "disabled" };
        lane.plan = plan;
        lane.checked = None;
        if lease.as_ref().is_some_and(|l| l.revision != lane.epoch) {
            return Err(storage(()));
        }
        let audit = self.push(kind, at, status, "", 0)?;
        store
            .set_many_with_audit(&[(KEY, json!(self)), (kind.lease(), json!(lease))], &audit)
            .map_err(storage)?;
        Ok(())
    }

    pub fn due(&self, kind: Kind, at: i64) -> bool {
        self.plan(kind).is_some_and(|p| {
            let lane = &self.lanes[&kind];
            lane.checked
                .is_none_or(|t| t.saturating_add(i64::from(p.config.every)) <= at)
        }) && !self.running()
    }

    fn running(&self) -> bool {
        self.history.iter().any(|e| e.finished_at.is_none())
    }

    pub fn blocked(&self, kind: Kind, at: i64) -> Option<&'static str> {
        let Some(plan) = self.plan(kind) else {
            return Some("disabled");
        };
        let lane = &self.lanes[&kind];
        if self.running() {
            return Some("in_progress");
        }
        if lane.day > at.div_euclid(DAY) || lane.attempted.is_some_and(|when| when > at) {
            return Some("clock_changed");
        }
        let config = &plan.config;
        if lane
            .attempted
            .is_some_and(|when| when.saturating_add(i64::from(config.every)) > at)
        {
            return Some("too_soon");
        }
        if lane.day == at.div_euclid(DAY) {
            if lane.runs >= config.max_runs {
                return Some("daily_limit");
            }
            if lane
                .reserved
                .checked_add(config.cost_microusd)
                .is_none_or(|v| v > config.daily_microusd)
            {
                return Some("budget_exhausted");
            }
        }
        None
    }

    pub fn skip(&mut self, store: &Store, kind: Kind, at: i64, reason: &str) -> Outcome<()> {
        self.lanes.entry(kind).or_default().checked = Some(at);
        self.record(store, kind, at, "skipped", reason, 0)?;
        Ok(())
    }

    pub fn observe(&mut self, pool: &str, windows: Vec<Window>, at: i64) -> Outcome<()> {
        let seen = &mut self.lanes.entry(Kind::Kicker).or_default().windows;
        seen.retain(|_, rows| rows.iter().any(|v| v.reset_at.saturating_add(3600) >= at));
        if !seen.contains_key(pool) && seen.len() >= 128 {
            return Err(storage(()));
        }
        seen.insert(pool.to_owned(), windows);
        Ok(())
    }

    pub fn reserve(&mut self, store: &Store, kind: Kind, at: i64) -> Outcome<String> {
        if let Some(reason) = self.blocked(kind, at) {
            return Err(Fault::new("conflict", reason));
        }
        let lane = self.lanes.get_mut(&kind).ok_or_else(|| storage(()))?;
        let amount = lane
            .plan
            .as_ref()
            .ok_or_else(|| storage(()))?
            .config
            .cost_microusd;
        if lane.day != at.div_euclid(DAY) {
            lane.day = at.div_euclid(DAY);
            lane.runs = 0;
            lane.reserved = 0;
        }
        lane.runs += 1;
        lane.reserved += amount;
        lane.checked = Some(at);
        lane.attempted = Some(at);
        self.record(store, kind, at, "running", "", amount)
    }

    fn record(
        &mut self,
        store: &Store,
        kind: Kind,
        at: i64,
        status: &str,
        reason: &str,
        cost: u64,
    ) -> Outcome<String> {
        let audit = self.push(kind, at, status, reason, cost)?;
        store.set_with_audit(KEY, self, &audit).map_err(storage)?;
        audit.operation.ok_or_else(|| storage(()))
    }

    fn push(
        &mut self,
        kind: Kind,
        at: i64,
        status: &str,
        reason: &str,
        cost: u64,
    ) -> Outcome<Audit> {
        let entry = Entry {
            id: Uuid::new_v4().to_string(),
            kind,
            started_at: at,
            finished_at: (status != "running").then_some(at),
            status: status.into(),
            reserved_microusd: cost,
            reason: reason.into(),
        };
        let audit = entry.audit();
        self.history.push_front(entry);
        if self.history.len() > 64 {
            let index = self
                .history
                .iter()
                .rposition(|e| e.finished_at.is_some())
                .ok_or_else(|| storage(()))?;
            self.history.remove(index);
        }
        Ok(audit)
    }

    pub fn finish(&mut self, store: &Store, id: &str, status: &str, reason: &str) -> Outcome<()> {
        let entry = self
            .history
            .iter_mut()
            .find(|e| e.id == id && e.finished_at.is_none())
            .ok_or_else(|| storage(()))?;
        entry.finished_at = Some(now());
        entry.status = status.to_owned();
        entry.reason = reason.to_owned();
        let audit = entry.audit();
        store.set_with_audit(KEY, self, &audit).map_err(storage)
    }

    pub fn recover(store: &Store) -> Outcome<()> {
        let mut state = Self::load(store)?;
        if state.running() {
            // A killed host may have left a subprocess behind. Neither
            // schedule may dispatch again before a fresh local approval.
            // Persist revocation and the interrupted receipt together.
            for lane in state.lanes.values_mut() {
                if lane.plan.take().is_some() {
                    lane.epoch = lane.epoch.checked_add(1).ok_or_else(|| storage(()))?;
                }
            }
        }
        while let Some(id) = state
            .history
            .iter()
            .find(|e| e.finished_at.is_none())
            .map(|e| e.id.clone())
        {
            state.finish(store, &id, "unknown", "interrupted")?;
        }
        Ok(())
    }
}
