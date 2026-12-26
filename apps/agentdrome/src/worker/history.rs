//! A single scheduler owns this journal. It stores only timing, application,
//! lane and controlled status codes. Never persist a provider response here.
use super::Schedule;
use agentdrome_contracts::{Audit, Fault, Outcome, now};
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use uuid::Uuid;

const KEY: &str = "collection.jobs.v1";
const LIMIT: usize = 150;
pub(super) const PARALLEL: usize = 6;

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Lane {
    Usage,
    Quota,
}
impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Quota => "quota",
        }
    }
    pub fn enabled(self, s: Schedule) -> bool {
        match self {
            Self::Usage => s.usage,
            Self::Quota => s.quota,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Running,
    Ok,
    Partial,
    Failed,
    Unknown,
    Cancelled,
}
impl Status {
    fn code(self) -> &'static str {
        match self {
            Self::Running => "started",
            Self::Ok => "ok",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Trigger {
    Start,
    Settings,
    Source,
    Timer,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub(super) struct Attempt {
    pub app: String,
    pub lane: Lane,
    operation: String,
    started_at: i64,
    finished_at: Option<i64>,
    trigger: Trigger,
    status: Status,
    error: Option<String>,
    failures: u32,
    last_success: Option<i64>,
    retry_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_run_at: Option<i64>,
}
impl Attempt {
    fn audit(&self) -> Audit {
        Audit {
            id: Uuid::new_v4().to_string(),
            operation: Some(self.operation.clone()),
            at: self.finished_at.unwrap_or(self.started_at),
            capability: format!("collection.{}", self.lane.name()),
            app: self.app.clone(),
            instance: "default".into(),
            plugin: "host".into(),
            status: self.status.code().into(),
            message: self.error.clone().unwrap_or_default(),
        }
    }

    fn last_run(&self) -> Option<i64> {
        match self.status {
            Status::Running | Status::Cancelled => self.last_run_at,
            _ => self.finished_at,
        }
    }

    fn next(&self, schedule: Schedule) -> i64 {
        let seconds = i64::try_from(schedule.seconds).unwrap_or(i64::MAX);
        // Do not run again immediately after a long query. A schedule edit
        // can change the interval but cannot shorten a provider's backoff.
        // A cancelled dispatch never reached a collector. Keep the prior
        // deadline, or allow immediate admission if there was no prior run.
        self.last_run()
            .map(|at| at.saturating_add(seconds))
            .unwrap_or_else(|| self.finished_at.unwrap_or(self.started_at))
            .max(self.retry_at.unwrap_or_default())
    }
    fn finish(&mut self, at: i64, status: Status, code: Option<&'static str>) {
        self.status = status;
        self.error = code.map(str::to_owned);
        self.finished_at = Some(at);
        if status == Status::Cancelled {
            return;
        }
        self.last_run_at = None;
        if status == Status::Ok {
            self.last_success = Some(at);
            self.failures = 0;
            self.retry_at = None;
        } else {
            let delay = (15_i64 << self.failures.min(8)).min(3600);
            self.retry_at = Some(at.saturating_add(delay));
            self.failures = self.failures.saturating_add(1);
        }
    }
}

fn error(_: impl Sized) -> Fault {
    Fault::new("storage_error", "Cannot access collection job history")
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct History {
    latest: BTreeMap<String, Attempt>,
    completed: VecDeque<Attempt>,
}

fn key(app: &str, lane: Lane) -> String {
    format!("{}:{app}", lane.name())
}

impl History {
    pub(super) fn load(store: &Store) -> Outcome<Self> {
        Ok(store.get(KEY).map_err(error)?.unwrap_or_default())
    }

    pub(super) fn due(&self, app: &str, lane: Lane, schedule: Schedule, at: i64) -> bool {
        lane.enabled(schedule)
            && self
                .latest
                .get(&key(app, lane))
                .is_none_or(|row| row.status != Status::Running && at >= row.next(schedule))
    }

    pub(super) fn start(
        &mut self,
        store: &Store,
        app: &str,
        lane: Lane,
        trigger: Trigger,
    ) -> Outcome<Attempt> {
        let k = key(app, lane);
        let prev = self.latest.get(&k);
        let attempt = Attempt {
            app: app.to_owned(),
            lane,
            operation: Uuid::new_v4().to_string(),
            started_at: now(),
            finished_at: None,
            trigger,
            status: Status::Running,
            error: None,
            failures: prev.map_or(0, |v| v.failures),
            last_success: prev.and_then(|v| v.last_success),
            retry_at: prev.and_then(|v| v.retry_at),
            last_run_at: prev.and_then(Attempt::last_run),
        };
        self.latest.insert(k, attempt.clone());
        store
            .set_with_audit(KEY, self, &attempt.audit())
            .map_err(error)?;
        Ok(attempt)
    }

    pub(super) fn finish(
        &mut self,
        store: &Store,
        mut row: Attempt,
        status: Status,
        code: Option<&'static str>,
    ) -> Outcome<()> {
        row.finish(now(), status, code);
        self.completed.push_front(row.clone());
        self.completed.truncate(LIMIT);
        self.latest.insert(key(&row.app, row.lane), row.clone());
        store.set_with_audit(KEY, self, &row.audit()).map_err(error)
    }

    // Store::open already reconciled the audit trace under its exclusive
    // process lock. An unfinished call may have reached a provider. Record
    // uncertainty and apply backoff instead of replaying it on startup.
    fn recover(&mut self, store: &Store) -> Outcome<()> {
        let mut changed = false;
        for item in self
            .latest
            .values_mut()
            .filter(|j| j.status == Status::Running)
        {
            item.finish(now(), Status::Unknown, Some("host_interrupted"));
            self.completed.push_front(item.clone());
            changed = true;
        }
        if changed {
            self.completed.truncate(LIMIT);
            store.set(KEY, self).map_err(error)?;
        }
        Ok(())
    }
}

pub(crate) fn recover_jobs(store: &Store) -> Outcome<()> {
    History::load(store)?.recover(store)
}

pub(crate) fn history(store: &Store, schedule: Schedule) -> Outcome<Value> {
    let jobs = History::load(store)?;
    let latest = jobs
        .latest
        .values()
        .map(|row| {
            let mut value = json!(row);
            if row.lane.enabled(schedule) && row.status != Status::Running {
                value["next_eligible_at"] = json!(row.next(schedule));
            }
            value
        })
        .collect::<Vec<_>>();
    Ok(json!({"limit":PARALLEL,"latest":latest,"history":jobs.completed}))
}

#[cfg(test)]
mod tests;
