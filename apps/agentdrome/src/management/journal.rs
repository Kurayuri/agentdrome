//! Only operation metadata survives restart. Confirmation material, request
//! bodies, plugin results and credentials must never enter the audit log.
use super::contract::{Actor, Context, Owner, Plan, Scope, changed};
use super::{denied, storage};
use agentdrome_contracts::{Audit, Fault, Outcome, now};
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const KEY: &str = "management.operations.v1";
const TTL: u64 = 120;
const MAX_ROWS: usize = 512;
const MAX_PENDING: usize = 64;
const MAX_BYTES: usize = 24 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Preview,
    Cancelled,
    Expired,
    Running,
    Succeeded,
    Failed,
    Unknown,
}

impl State {
    fn audit(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Running => "started",
            Self::Succeeded => "ok",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: Uuid,
    pub node: String,
    pub action: String,
    pub scope: Scope,
    pub state: State,
    pub created_at: i64,
    pub updated_at: i64,
    pub expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    record: Record,
    owner: Owner,
}

pub struct Pending {
    pub input: Value,
    pub plan: Plan,
    pub generation: u64,
    pub revision: u64,
    bytes: usize,
    deadline: Instant,
}

struct Receipt {
    one_time: bool,
    generation: u64,
    revision: u64,
    source: Option<String>,
    owner_epoch: u64,
    session: String,
    ticket_hash: [u8; 32],
    pending: Option<Pending>,
    // An ephemeral duplicate response is only available to the same session.
    result: Option<(Value, usize, Instant)>,
}

impl Receipt {
    fn check(&self, actor: &Actor, ticket: &str) -> Outcome<()> {
        if self.owner_epoch != actor.generation
            || self.session != actor.session
            || ticket.len() != 64
            || !bool::from(self.ticket_hash.ct_eq(&Sha256::digest(ticket.as_bytes())))
        {
            return Err(denied());
        }
        Ok(())
    }
}

pub struct Journal {
    entries: VecDeque<Entry>,
    live: HashMap<Uuid, Receipt>,
}

fn not_found() -> Fault {
    Fault::new("not_found", "No operation for this administrator")
}
fn expired() -> Fault {
    Fault::new("expired", "Preview is no longer valid")
}
fn busy() -> Fault {
    Fault::new("busy", "Too many active management operations")
}

impl Journal {
    pub fn open(store: &Store) -> anyhow::Result<Self> {
        let mut entries: VecDeque<Entry> = store.get(KEY)?.unwrap_or_default();
        anyhow::ensure!(entries.len() <= MAX_ROWS, "invalid management history");
        let mut interrupted = false;
        for row in &mut entries {
            let op = &mut row.record;
            match op.state {
                State::Preview => op.state = State::Expired,
                State::Running => {
                    op.state = State::Unknown;
                    op.error = Some("host_interrupted".into());
                }
                _ => continue,
            }
            op.updated_at = now();
            interrupted = true;
        }
        // Store::open has already closed any 'started' audit rows as unknown.
        if interrupted {
            store.set(KEY, &entries)?;
        }
        Ok(Self {
            entries,
            live: HashMap::new(),
        })
    }

    pub fn get(&self, actor: &Actor, id: Uuid) -> Outcome<&Record> {
        self.entries
            .iter()
            .find(|row| row.owner == actor.owner && row.record.id == id)
            .map(|row| &row.record)
            .ok_or_else(not_found)
    }

    pub fn list<'a>(&'a self, actor: &'a Actor) -> impl Iterator<Item = &'a Record> {
        self.entries
            .iter()
            .rev()
            .filter(move |row| row.owner == actor.owner)
            .map(|row| &row.record)
    }

    fn persist(&mut self, store: &Store, row: Entry) -> Outcome<()> {
        let mut next = self.entries.clone();
        let mut evict = None;
        let record = &row.record;
        let audit = Audit {
            id: Uuid::new_v4().to_string(),
            operation: Some(record.id.to_string()),
            at: record.updated_at,
            capability: record.action.clone(),
            app: record.scope.app.clone(),
            instance: if record.scope.instance.is_empty() {
                "default".into()
            } else {
                record.scope.instance.clone()
            },
            status: record.state.audit().into(),
            plugin: "host".into(),
            message: record.error.clone().unwrap_or_default(),
        };
        if let Some(slot) = next.iter_mut().find(|entry| entry.record.id == record.id) {
            *slot = row;
        } else {
            if next.len() >= MAX_ROWS {
                let position = next
                    .iter()
                    .position(|e| !matches!(e.record.state, State::Running | State::Preview))
                    .ok_or_else(busy)?;
                evict = next.remove(position).map(|e| e.record.id);
            }
            next.push_back(row);
        }
        store.set_with_audit(KEY, &next, &audit).map_err(storage)?;
        self.entries = next;
        if let Some(id) = evict {
            self.live.remove(&id);
        }
        Ok(())
    }

    fn transition(
        &mut self,
        store: &Store,
        id: Uuid,
        state: State,
        error: Option<&str>,
    ) -> Outcome<Value> {
        let mut row = self
            .entries
            .iter()
            .find(|e| e.record.id == id)
            .cloned()
            .ok_or_else(not_found)?;
        row.record.state = state;
        row.record.updated_at = now();
        row.record.error = error.map(str::to_owned);
        let result = json!({"operation":row.record});
        self.persist(store, row)?;
        Ok(result)
    }

    pub fn prune(&mut self, store: &Store) -> Outcome<()> {
        let tick = Instant::now();
        let at = now();
        let mut stale = Vec::new();
        for row in &self.entries {
            let record = &row.record;
            let Some(receipt) = self.live.get_mut(&record.id) else {
                continue;
            };
            if record.state == State::Preview
                && (record.expires_at <= at
                    || receipt.pending.as_ref().is_none_or(|p| p.deadline <= tick))
            {
                stale.push(record.id);
            }
            if receipt
                .result
                .as_ref()
                .is_some_and(|(_, _, expires)| *expires <= tick)
            {
                receipt.result = None;
            }
        }
        for id in stale {
            self.transition(store, id, State::Expired, None)?;
            self.live.remove(&id);
        }
        Ok(())
    }

    pub fn preview(
        &mut self,
        ctx: &Context<'_>,
        generation: u64,
        input: Value,
        plan: Plan,
    ) -> Outcome<Value> {
        let store = ctx.app.core.store();
        let id = ctx.operation;
        let actor = ctx.actor;
        let at = now();
        let payload = serde_json::to_vec(&(
            &actor.owner,
            &actor.session,
            actor.generation,
            &ctx.app.core.node.id,
            id,
            ctx.action.id,
            ctx.scope,
            ctx.revision,
            generation,
            &input,
            &plan,
        ))
        .map_err(storage)?;
        let bytes = payload.len();
        let pending: Vec<_> = self
            .live
            .values()
            .filter_map(|entry| entry.pending.as_ref())
            .collect();
        if pending.len() >= MAX_PENDING
            || bytes + pending.iter().map(|p| p.bytes).sum::<usize>() > MAX_BYTES
        {
            return Err(busy());
        }
        // Random salt prevents a visible ticket being an oracle for input data.
        let ticket = format!(
            "{:x}",
            Sha256::new()
                .chain_update(crate::local::token())
                .chain_update(payload)
                .finalize()
        );
        let record = Record {
            id,
            node: ctx.app.core.node.id.clone(),
            action: ctx.action.id.into(),
            scope: ctx.scope.clone(),
            state: State::Preview,
            created_at: at,
            updated_at: at,
            expires_at: at + TTL as i64,
            error: None,
        };
        let response = json!({"operation":record, "ticket":ticket, "review":plan.review});
        self.persist(
            store,
            Entry {
                record,
                owner: actor.owner.clone(),
            },
        )?;
        self.live.insert(
            id,
            Receipt {
                one_time: ctx.action.one_time,
                generation,
                revision: ctx.revision,
                source: ctx.source.map(str::to_owned),
                owner_epoch: actor.generation,
                session: actor.session.clone(),
                ticket_hash: Sha256::digest(ticket.as_bytes()).into(),
                pending: Some(Pending {
                    input,
                    plan,
                    generation,
                    revision: ctx.revision,
                    bytes,
                    deadline: Instant::now() + Duration::from_secs(TTL),
                }),
                result: None,
            },
        );
        Ok(response)
    }

    /// Call only while holding the same journal lock as cancellation. A
    /// completed or detached approval has no cancellable dependent work.
    pub(super) fn pending(&self, actor: &Actor, id: Uuid) -> Option<&Pending> {
        if self.get(actor, id).ok()?.state != State::Preview {
            return None;
        }
        self.live.get(&id)?.pending.as_ref()
    }

    pub fn cancel(&mut self, store: &Store, actor: &Actor, id: Uuid) -> Outcome<Value> {
        let record = self.get(actor, id)?;
        if record.state == State::Cancelled {
            return Ok(json!({"operation":record}));
        }
        if record.state != State::Preview {
            return Err(Fault::new(
                "conflict",
                "Only a pending preview can be cancelled",
            ));
        }
        let response = self.transition(store, id, State::Cancelled, None)?;
        self.live.remove(&id);
        Ok(response)
    }

    /// Move the only copy of the draft out after durable admission. A second
    /// confirm sees a receipt, never another draft to execute.
    pub fn start(
        &mut self,
        ctx: &Context<'_>,
        generation: u64,
        ticket: &str,
    ) -> Outcome<Result<Pending, Value>> {
        let id = ctx.operation;
        let record = self.get(ctx.actor, id)?;
        let live = self.live.get(&id).ok_or_else(expired)?;
        live.check(ctx.actor, ticket)?;
        if record.state != State::Preview {
            let mut view = json!({"operation":record});
            if live.generation == generation
                && live.revision == ctx.revision
                && live.source.as_deref() == ctx.source
                && let Some((result, _, until)) = &live.result
                && *until > Instant::now()
            {
                view["result"] = result.clone();
            }
            return Ok(Err(view));
        }
        let draft = live.pending.as_ref().ok_or_else(expired)?;
        if record.expires_at <= now() || draft.deadline <= Instant::now() {
            return Err(expired());
        }
        if draft.generation != generation
            || draft.revision != ctx.revision
            || live.source.as_deref() != ctx.source
        {
            self.transition(ctx.app.core.store(), id, State::Failed, Some("conflict"))?;
            self.live.remove(&id);
            return Err(changed());
        }
        self.transition(ctx.app.core.store(), id, State::Running, None)?;
        Ok(Ok(self
            .live
            .get_mut(&id)
            .and_then(|row| row.pending.take())
            .ok_or_else(expired)?))
    }

    pub fn finish(&mut self, store: &Store, id: Uuid, result: Outcome<Value>) -> Outcome<Value> {
        let (state, error) = match &result {
            Ok(_) => (State::Succeeded, None),
            Err(error) => {
                let state = match error.code.as_str() {
                    "outcome_unknown" | "offline" | "plugin_timeout" | "plugin_protocol"
                    | "storage_error" => State::Unknown,
                    _ => State::Failed,
                };
                // No upstream message or arbitrary error string goes to disk.
                let code = match error.code.as_str() {
                    "forbidden"
                    | "unauthorized"
                    | "conflict"
                    | "expired"
                    | "not_found"
                    | "unavailable"
                    | "offline"
                    | "storage_error"
                    | "invalid_request"
                    | "cancelled"
                    | "plugin_timeout"
                    | "plugin_protocol"
                    | "outcome_unknown"
                    | "busy"
                    | "upgrade_required"
                    | "verification_failed"
                    | "unsupported"
                    | "reauthentication_required" => &error.code,
                    _ => "operation_failed",
                };
                (state, Some(code))
            }
        };
        let mut response = self.transition(store, id, state, error).map_err(|_| {
            // A failed write of the final audit row cannot undo a side effect.
            // Store::open reconciles the durable "started" row on restart.
            if let Some(row) = self.entries.iter_mut().find(|e| e.record.id == id) {
                row.record.state = State::Unknown;
                row.record.error = Some("storage_error".into());
            }
            Fault::new(
                "outcome_unknown",
                "Verify the target before taking further action",
            )
        })?;
        if let Ok(result) = result {
            let size = serde_json::to_vec(&result).map_err(storage)?.len();
            let used = self
                .live
                .values()
                .filter_map(|e| e.result.as_ref())
                .map(|v| v.1)
                .sum::<usize>();
            if size + used <= MAX_BYTES
                && let Some(row) = self.live.get_mut(&id)
                && !row.one_time
            {
                row.result = Some((
                    result.clone(),
                    size,
                    Instant::now() + Duration::from_secs(TTL),
                ));
            }
            response["result"] = result;
        }
        Ok(response)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
