//! Short-lived target-only state. Neither a replayed confirmation nor an
//! operations listing can reveal a device code, even to the initiating user.
use super::{
    App, Context, Outcome,
    accounts::Account,
    changed, codex,
    contract::{Action, Actor, Scope},
    denied,
    proof::Proof,
    runner, storage,
};
use agentdrome_contracts::{Fault, now};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<Uuid, Entry>>);

pub(super) struct Attempt {
    pub account: Account,
    pub generation: u64,
    pub id: Uuid,
    pub expires: i64,
    pub stop: Notify,
    actor: Actor,
    pub action: &'static Action,
    scope: Scope,
    revision: u64,
    source: Option<String>,
    started: Instant,
}

impl Attempt {
    fn owned(&self, ctx: &Context<'_>) -> bool {
        self.actor.owner == ctx.actor.owner
            && self.actor.session == ctx.actor.session
            && self.actor.generation == ctx.actor.generation
            && self.scope == *ctx.scope
            && self.source.as_deref() == ctx.source
            && self.revision == ctx.revision
    }

    pub(super) fn check(&self, app: &App) -> Outcome<()> {
        Context {
            app,
            actor: &self.actor,
            operation: self.id,
            scope: &self.scope,
            action: self.action,
            revision: self.revision,
            source: self.source.as_deref(),
        }
        .check()
    }
}

pub(super) enum State {
    Starting,
    Waiting(Zeroizing<String>),
    External(&'static str),
    Checking,
    Cancelling,
    Verified(Proof),
    Ended(&'static str),
}

struct Entry {
    task: Arc<Attempt>,
    state: State,
}

impl Entry {
    fn active(&self) -> bool {
        !matches!(self.state, State::Ended(_) | State::Verified(_))
    }

    fn status(&self) -> Value {
        let task = &self.task;
        let mut data = json!({"attempt_id":task.id,"account_id":task.account.id,
            "revision":task.account.revision,"expires_at":task.expires,"app":task.account.app});
        let state = match &self.state {
            State::Waiting(code) if now() < task.expires => {
                data["user_code"] = json!(code.as_str());
                data["verification_url"] = json!(codex::URL);
                "waiting"
            }
            State::Waiting(_) => "expired",
            State::External(observation) => {
                data["observation"] = json!(observation);
                "external"
            }
            State::Starting => "starting",
            State::Checking => "checking",
            State::Cancelling => "cancelling",
            State::Verified(proof) => {
                data["proof"] = proof.view();
                "verified"
            }
            State::Ended(result) => result,
        };
        data["state"] = json!(state);
        data
    }
}

impl Sessions {
    fn lock(&self) -> Outcome<MutexGuard<'_, HashMap<Uuid, Entry>>> {
        let mut entries = self.0.lock().map_err(storage)?;
        entries.retain(|_, e| e.active() || e.task.started.elapsed() < Duration::from_secs(600));
        Ok(entries)
    }

    pub(super) fn recent(&self, ctx: &Context<'_>) -> Outcome<Option<Uuid>> {
        Ok(self
            .lock()?
            .values()
            .find(|e| e.task.owned(ctx))
            .map(|e| e.task.id))
    }

    pub(super) fn start(
        &self,
        ctx: &Context<'_>,
        account: Account,
        generation: u64,
    ) -> Outcome<Value> {
        let weak = ctx.app.management.console()?.app.clone();
        let mut entries = self.lock()?;
        if entries.len() >= 32
            || entries
                .values()
                .any(|e| e.active() && (e.task.owned(ctx) || e.task.account.id == account.id))
        {
            return Err(Fault::new("busy", "请先结束进行中的登录。"));
        }
        ctx.check()?;
        entries.retain(|_, e| !e.task.owned(ctx));
        let task = Arc::new(Attempt {
            account,
            generation,
            actor: ctx.actor.clone(),
            id: ctx.operation,
            action: ctx.action,
            scope: ctx.scope.clone(),
            revision: ctx.revision,
            source: ctx.source.map(str::to_owned),
            started: Instant::now(),
            expires: (now() + 240).min(ctx.actor.verified_until),
            stop: Notify::new(),
        });
        entries.insert(
            task.id,
            Entry {
                task: task.clone(),
                state: State::Starting,
            },
        );
        tokio::spawn(async move {
            if let Some(app) = weak.upgrade() {
                runner::run(&app, &task).await;
            }
        });
        Ok(json!({"attempt_id":ctx.operation}))
    }

    pub(super) fn update(&self, task: &Attempt, next: State) {
        if let Ok(mut entries) = self.lock()
            && let Some(entry) = entries.get_mut(&task.id)
            && entry.active()
        {
            if matches!(entry.state, State::Cancelling) {
                if matches!(next, State::Ended(_) | State::Verified(_)) {
                    entry.state = State::Ended("cancelled");
                }
            } else {
                entry.state = next;
            }
        }
    }

    pub(super) fn status(&self, ctx: &Context<'_>, id: Uuid) -> Outcome<Value> {
        let entries = self.lock()?;
        let entry = entries
            .get(&id)
            .filter(|e| e.task.owned(ctx))
            .ok_or_else(denied)?;
        Ok(entry.status())
    }

    pub(super) fn cancel(&self, ctx: &Context<'_>, id: Uuid, apply: bool) -> Outcome<Value> {
        let mut entries = self.lock()?;
        let entry = entries
            .get_mut(&id)
            .filter(|e| e.task.owned(ctx))
            .ok_or_else(denied)?;
        if !entry.active() {
            return Err(changed());
        }
        if apply {
            ctx.check()?;
            entry.state = State::Cancelling;
            entry.task.stop.notify_one();
        }
        Ok(json!({"app":entry.task.account.app,"account":entry.task.account.name,"attempt_id":id}))
    }

    pub(super) fn verified(&self, ctx: &Context<'_>, id: Uuid) -> Outcome<(Arc<Attempt>, Proof)> {
        let entries = self.lock()?;
        let entry = entries
            .get(&id)
            .filter(|e| e.task.owned(ctx))
            .ok_or_else(denied)?;
        match &entry.state {
            State::Verified(proof) => Ok((entry.task.clone(), proof.clone())),
            _ => Err(changed()),
        }
    }

    pub(super) fn complete(&self, id: Uuid) {
        if let Ok(mut entries) = self.lock() {
            entries.remove(&id);
        }
    }
}
