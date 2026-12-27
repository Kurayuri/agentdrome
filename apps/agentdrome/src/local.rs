//! Local host preferences and browser trust. This control surface is never
//! exposed to paired peers or plugins. Settings use the same two-step flow
//! for the Web UI and CLI, with single-use approvals tied to their issuer.
mod devices;
mod schedule;

pub use devices::token;
#[cfg(target_os = "linux")]
pub use schedule::approved as collection_approved;
pub use schedule::{Schedule, apply_schedule};

use crate::host::invalid;
use agentdrome_contracts::{Audit, Fault, Outcome, Reply, now};
use agentdrome_core::Store;
use devices::Devices;
use schedule::Settings;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;
use uuid::Uuid;

fn storage(_: impl Sized) -> Fault {
    Fault::new("storage_error", "Cannot access the local console settings")
}

fn forbidden() -> Fault {
    Fault::new(
        "forbidden",
        "Use a fresh local console link for this action",
    )
}

#[derive(Clone, PartialEq, Eq)]
pub enum Principal {
    Cli,
    Temporary,
    Device(String),
    #[cfg(target_os = "linux")]
    Admin(crate::identity::Admin),
}
impl Principal {
    fn id(&self) -> Option<&str> {
        match self {
            Self::Device(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Collection {},
    Jobs {},
    #[cfg(target_os = "linux")]
    Probes {},
    Pause {
        revision: u64,
        paused: bool,
    },
    Sessions {},
    Configure {
        revision: u64,
        schedule: Schedule,
    },
    Remember {
        label: String,
        days: u16,
    },
    Revoke {
        id: String,
    },
    Confirm {
        operation_id: String,
    },
}

struct Pending {
    command: Command,
    principal: Principal,
    capability: &'static str,
    expires: Instant,
    trace: String,
}

struct State {
    devices: Devices,
    settings: Settings,
    pending: HashMap<String, Pending>,
}

pub struct Controls {
    state: Mutex<State>,
    schedule: watch::Sender<Schedule>,
}

pub struct Response {
    pub body: Reply,
    pub cookie: Option<String>,
}

impl Response {
    fn ok(value: Value) -> Self {
        Self {
            body: Reply::ok(value),
            cookie: None,
        }
    }
}

impl Controls {
    pub fn open(store: &Store) -> Outcome<(Arc<Self>, watch::Receiver<Schedule>)> {
        #[cfg(target_os = "linux")]
        if crate::supervisor::maintenance() {
            return Ok(Self::new(Settings::default(), Devices::default()));
        }
        crate::worker::recover_jobs(store)?;
        let settings = Settings::load(store)?;
        let devices = Devices::load(store)?;
        Ok(Self::new(settings, devices))
    }

    fn new(settings: Settings, devices: Devices) -> (Arc<Self>, watch::Receiver<Schedule>) {
        let (schedule, receiver) = watch::channel(settings.effective());
        let state = Mutex::new(State {
            settings,
            devices,
            pending: HashMap::new(),
        });
        (Arc::new(Self { state, schedule }), receiver)
    }

    pub fn authenticate(&self, proof: &str, cookies: &str) -> Option<Principal> {
        self.state
            .lock()
            .ok()?
            .devices
            .authenticate(proof, cookies, now())
    }

    pub fn cli(&self, store: &Store, data: Value) -> Outcome<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Envelope {
            command: Command,
            apply: bool,
        }
        let Envelope { command, apply } = serde_json::from_value(data).map_err(|_| invalid())?;
        let mut result = self.execute(store, Principal::Cli, command)?.body;
        if let Some(operation_id) = result.operation_id.take() {
            if apply {
                result = self
                    .execute(store, Principal::Cli, Command::Confirm { operation_id })?
                    .body;
            } else {
                // CLI previews are informative. A one-shot host cannot keep
                // pending operations alive between commands.
                self.state
                    .lock()
                    .map_err(storage)?
                    .pending
                    .remove(&operation_id);
                result.result["next"] = json!("Run again with --apply to authorize this operation");
            }
        }
        Ok(json!(result))
    }

    pub fn web(&self, store: &Store, principal: Principal, input: Value) -> Outcome<Response> {
        self.execute(
            store,
            principal,
            serde_json::from_value(input).map_err(|_| invalid())?,
        )
    }

    #[cfg(target_os = "linux")]
    pub fn collection(&self, store: &Store) -> Outcome<Value> {
        let settings = self.state.lock().map_err(storage)?.settings;
        Ok(json!({"settings":settings.managed_view(),
            "jobs":crate::worker::history(store,settings.effective())?}))
    }

    /// Management owns its own confirmation. Compute the diff without
    /// allocating a second legacy ticket. Apply checks both the durable
    /// revision and the exact effective policy under the scheduler lock.
    #[cfg(target_os = "linux")]
    pub fn managed_schedule(
        &self,
        store: &Store,
        input: Value,
        expected: Option<(&Value, Option<crate::management::schedule::Lease>)>,
    ) -> Outcome<Value> {
        let mut state = self.state.lock().map_err(storage)?;
        let command = serde_json::from_value(input).map_err(|_| invalid())?;
        let next = match command {
            Command::Configure { revision, schedule } => {
                state.settings.changed(revision, schedule)?
            }
            Command::Pause { revision, paused } => state.settings.paused(revision, paused)?,
            _ => return Err(invalid()),
        };
        let diff = json!({"before":state.settings.managed_view(), "after":next.managed_view()});
        if let Some((expected, lease)) = expected {
            if &diff != expected || lease.as_ref().is_some_and(|l| l.revision != next.revision) {
                return Err(Fault::new("conflict", "Review the updated collection plan"));
            }
            next.save_managed(store, lease)?;
            self.notify_schedule(&mut state, next);
            let actual = Settings::load(store)?.managed_view();
            if actual != diff["after"] {
                return Err(Fault::new("outcome_unknown", "Review the current schedule"));
            }
            return Ok(actual);
        }
        Ok(diff)
    }

    fn publish_schedule(&self, state: &mut State, store: &Store, next: Settings) -> Outcome<()> {
        next.save(store)?;
        self.notify_schedule(state, next);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn recheck_schedule(&self, store: &Store) -> Outcome<()> {
        let mut state = self.state.lock().map_err(storage)?;
        self.notify_schedule(&mut state, Settings::load(store)?);
        Ok(())
    }

    fn notify_schedule(&self, state: &mut State, next: Settings) {
        state.settings = next;
        // A redundant save must not trigger another network query.
        self.schedule.send_if_modified(|value| {
            let previous = *value;
            *value = next.effective();
            previous != *value
        });
    }

    fn execute(&self, store: &Store, principal: Principal, command: Command) -> Outcome<Response> {
        let mut state = self.state.lock().map_err(storage)?;
        if let Some(id) = principal.id() {
            state
                .devices
                .find(id)
                .map_err(|_| Fault::new("unauthorized", "Session expired"))?;
        }
        state.pending.retain(|_, job| job.expires > Instant::now());
        // Once an administrator has enrolled, changes from the old Web form
        // must not bypass the management admission and step-up flow. Existing
        // CLI automation and installations with no administrator still work.
        #[cfg(target_os = "linux")]
        if principal != Principal::Cli {
            let requested = match &command {
                Command::Confirm { operation_id } => {
                    state.pending.get(operation_id).map(|p| &p.command)
                }
                _ => Some(&command),
            };
            if matches!(
                requested,
                Some(Command::Pause { .. } | Command::Configure { .. })
            ) && store
                .get::<Value>("console.identity.v1")
                .map_err(storage)?
                .is_some()
            {
                return Err(Fault::new(
                    "forbidden",
                    "Use administrator management to change collection settings",
                ));
            }
        }
        let (capability, result) = match &command {
            Command::Collection {} => {
                #[cfg(target_os = "linux")]
                if principal != Principal::Cli
                    && store
                        .get::<Value>("console.identity.v1")
                        .map_err(storage)?
                        .is_some()
                {
                    let mut view = state.settings.view();
                    view["managed"] = Value::Bool(true);
                    return Ok(Response::ok(view));
                }
                return Ok(Response::ok(state.settings.view()));
            }
            #[cfg(target_os = "linux")]
            Command::Probes {} => return Ok(Response::ok(crate::probes::status(store)?)),
            Command::Jobs {} => {
                return Ok(Response::ok(crate::worker::history(
                    store,
                    state.settings.effective(),
                )?));
            }
            Command::Pause { revision, paused } => {
                let next = state.settings.paused(*revision, *paused)?;
                (
                    if *paused {
                        "collection.pause"
                    } else {
                        "collection.resume"
                    },
                    next.view(),
                )
            }
            Command::Sessions {} => return Ok(Response::ok(state.devices.list(&principal))),
            Command::Configure { revision, schedule } => {
                let next = state.settings.changed(*revision, *schedule)?;
                ("collection.configure", next.view())
            }
            Command::Remember { label, days } => {
                if principal != Principal::Temporary {
                    return Err(forbidden());
                }
                state.devices.check_issue(label, *days)?;
                ("session.remember", json!({"label":label, "days":days}))
            }
            Command::Revoke { id } => {
                if principal.id().is_some_and(|current| current != id) {
                    return Err(forbidden());
                }
                ("session.revoke", state.devices.find(id)?)
            }
            Command::Confirm { operation_id } => {
                if state
                    .pending
                    .get(operation_id)
                    .is_some_and(|job| job.principal != principal)
                {
                    return Err(forbidden());
                }
                let job = state
                    .pending
                    .remove(operation_id)
                    .ok_or_else(|| Fault::new("expired", "Preview expired or already confirmed"))?;
                audit(store, job.capability, &job.trace, "started")?;
                let result = self.apply(&mut state, store, job.command);
                let status = if result.is_ok() { "ok" } else { "failed" };
                audit(store, job.capability, &job.trace, status).map_err(|_| {
                    Fault::new("outcome_unknown", "Check the settings before trying again")
                })?;
                return result;
            }
        };
        if state.pending.len() >= 128 {
            return Err(Fault::new("busy", "Too many pending operations"));
        }
        let id = Uuid::new_v4().to_string();
        let trace = Uuid::new_v4().to_string();
        audit(store, capability, &trace, "preview")?;
        state.pending.insert(
            id.clone(),
            Pending {
                capability,
                principal,
                trace,
                command,
                expires: Instant::now() + Duration::from_secs(120),
            },
        );
        Ok(Response {
            body: Reply {
                result,
                status: "preview".into(),
                operation_id: Some(id),
            },
            cookie: None,
        })
    }

    fn apply(&self, state: &mut State, store: &Store, command: Command) -> Outcome<Response> {
        let (result, cookie) = match command {
            Command::Configure { .. } | Command::Pause { .. } => {
                let next = match command {
                    Command::Configure { revision, schedule } => {
                        state.settings.changed(revision, schedule)?
                    }
                    Command::Pause { revision, paused } => {
                        state.settings.paused(revision, paused)?
                    }
                    _ => unreachable!(),
                };
                self.publish_schedule(state, store, next)?;
                return Ok(Response::ok(next.view()));
            }
            Command::Remember { label, days } => state.devices.issue(store, label, days)?,
            Command::Revoke { id } => state.devices.revoke(store, &id)?,
            _ => return Err(invalid()),
        };
        Ok(Response {
            body: Reply::ok(result),
            cookie: Some(cookie),
        })
    }
}

fn audit(store: &Store, capability: &str, trace: &str, status: &str) -> Outcome<()> {
    store
        .append(&Audit {
            id: Uuid::new_v4().to_string(),
            operation: Some(trace.into()),
            at: now(),
            capability: capability.into(),
            app: String::new(),
            instance: "default".into(),
            plugin: "host".into(),
            status: status.into(),
            message: String::new(),
        })
        .map_err(storage)
}
