//! Child handles are never reconstructed from PIDs. A detached Web reader
//! does not own the process. Dropping the host closes all command channels.
use super::{
    Context, Outcome, authority, changed, denied,
    protocol::{self, Client, Event, unavailable},
    storage,
};
use crate::{
    host::App,
    management::contract::{Action, Actor, Scope},
};
use agentdrome_contracts::{Fault, now};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    os::unix::process::ExitStatusExt,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, interval, timeout},
};
use uuid::Uuid;

const MAX_PROCESSES: usize = 16;
const MAX_HISTORY: usize = 64 * 1024;
const MAX_LINES: usize = 128;

#[derive(Clone, Serialize)]
pub(super) struct Run {
    pub id: Uuid,
    pub pid: u32,
    pub running: bool,
    pub busy: bool,
    pub proxy: bool,
    pub model: Option<String>,
    pub turns: u64,
    started_at: i64,
    stopped_at: Option<i64>,
    exit_code: Option<i32>,
    signal: Option<i32>,
    reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Line {
    at: i64,
    source: &'static str,
    text: String,
}

#[derive(Default)]
pub(super) struct History {
    lines: VecDeque<Line>,
    truncated: bool,
    bytes: usize,
}

impl History {
    pub fn push(&mut self, source: &'static str, text: &str) {
        let mut text: String = text
            .chars()
            .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
            .collect();
        if text.len() > MAX_HISTORY {
            let mut end = MAX_HISTORY;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            self.truncated = true;
        }
        while self.lines.len() >= MAX_LINES || self.bytes + text.len() > MAX_HISTORY {
            let Some(first) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= first.text.len();
            self.truncated = true;
        }
        self.bytes += text.len();
        self.lines.push_back(Line {
            at: now(),
            source,
            text,
        });
    }

    pub fn view(&self, run: &Run) -> Value {
        json!({"run":run,"lines":self.lines,"truncated":self.truncated})
    }
}

struct State {
    run: Run,
    history: History,
}

enum Command {
    Stop(oneshot::Sender<()>),
    Send {
        text: String,
        permit: Box<Permit>,
        acknowledged: oneshot::Sender<Outcome<()>>,
    },
}

/// Re-check the actor after the command reaches the child worker. Holding a
/// handle or reconnecting to the same PID never authorizes another message.
struct Permit {
    actor: Actor,
    source: Option<String>,
    action: &'static Action,
    operation: Uuid,
    revision: u64,
    scope: Scope,
}

impl Permit {
    fn check(&self, app: &Weak<App>) -> Outcome<()> {
        let app = app.upgrade().ok_or_else(denied)?;
        Context {
            app: &app,
            actor: &self.actor,
            source: self.source.as_deref(),
            action: self.action,
            operation: self.operation,
            revision: self.revision,
            scope: &self.scope,
        }
        .check()
    }
}

#[derive(Clone)]
struct Handle {
    state: Arc<Mutex<State>>,
    commands: mpsc::Sender<Command>,
    grant: Option<u64>,
    binary: Value,
}

#[derive(Default)]
pub struct Runtime {
    sessions: Mutex<BTreeMap<Uuid, Handle>>,
}

fn limit() -> Fault {
    Fault::new("busy", "目标上已有过多运行中的受管实例")
}
fn unknown() -> Fault {
    Fault::new(
        "outcome_unknown",
        "客户端未确认结果，请回读实例状态，不要自动重试",
    )
}

impl Runtime {
    fn handle(&self, id: Uuid, expected: Uuid) -> Outcome<Handle> {
        let handle = self
            .sessions
            .lock()
            .map_err(storage)?
            .get(&id)
            .cloned()
            .ok_or_else(changed)?;
        if handle.state.lock().map_err(storage)?.run.id != expected {
            return Err(changed());
        }
        Ok(handle)
    }

    pub(super) fn status(&self, id: Uuid) -> Outcome<Option<Run>> {
        let sessions = self.sessions.lock().map_err(storage)?;
        sessions
            .get(&id)
            .map(|h| Ok(h.state.lock().map_err(storage)?.run.clone()))
            .transpose()
    }

    pub(super) fn output(&self, ctx: &Context<'_>, id: Uuid, expected: Uuid) -> Outcome<Value> {
        let handle = self.handle(id, expected)?;
        if handle.grant != (!ctx.actor.local_to(ctx.app)).then_some(ctx.revision) {
            return Err(denied());
        }
        ctx.check()?;
        let state = handle.state.lock().map_err(storage)?;
        Ok(state.history.view(&state.run))
    }

    pub(super) fn capacity(&self, id: Uuid) -> Outcome<()> {
        let sessions = self.sessions.lock().map_err(storage)?;
        let mut active = 0;
        for (key, process) in sessions.iter() {
            if *key != id && process.state.lock().map_err(storage)?.run.running {
                active += 1;
            }
        }
        if active >= MAX_PROCESSES {
            return Err(limit());
        }
        Ok(())
    }

    pub(super) fn remove(&self, id: Uuid) -> Outcome<()> {
        self.sessions.lock().map_err(storage)?.remove(&id);
        Ok(())
    }

    pub(super) fn register(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        client: Client,
        binary: Value,
    ) -> Outcome<()> {
        let app = ctx.app.management.console()?.app.clone();
        let pid = client.child.id().ok_or_else(unavailable)?;
        let grant = (!ctx.actor.local_to(ctx.app)).then_some(ctx.revision);
        let mut history = History::default();
        history.push(
            "status",
            if client.thread.is_empty() {
                "客户端已就绪，后台服务正在运行。"
            } else {
                "已建立独立的只读交互会话，等待输入。"
            },
        );
        let state = Arc::new(Mutex::new(State {
            run: Run {
                id: ctx.operation,
                pid,
                running: true,
                busy: false,
                proxy: client.route.is_some(),
                model: client.model.clone(),
                turns: 0,
                started_at: now(),
                stopped_at: None,
                exit_code: None,
                signal: None,
                reason: None,
            },
            history,
        }));
        let (commands, rx) = mpsc::channel(1);
        let handle = Handle {
            state: state.clone(),
            commands,
            grant,
            binary,
        };
        let mut sessions = self.sessions.lock().map_err(storage)?;
        if let Some(previous) = sessions.get(&id)
            && previous.state.lock().map_err(storage)?.run.running
        {
            return Err(changed());
        }
        sessions.insert(id, handle);
        tokio::spawn(supervise(app, grant, client, state, rx));
        Ok(())
    }

    pub(super) async fn stop(&self, id: Uuid, run: Uuid) -> Outcome<()> {
        let handle = self.handle(id, run)?;
        let (tx, rx) = oneshot::channel();
        handle
            .commands
            .try_send(Command::Stop(tx))
            .map_err(|_| changed())?;
        timeout(Duration::from_secs(4), rx)
            .await
            .map_err(|_| unknown())?
            .map_err(|_| unknown())
    }

    pub(super) async fn send(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
        run: Uuid,
        text: String,
        binary: &Value,
    ) -> Outcome<()> {
        let handle = self.handle(id, run)?;
        if &handle.binary != binary {
            return Err(changed());
        }
        if handle.grant != (!ctx.actor.local_to(ctx.app)).then_some(ctx.revision) {
            return Err(denied());
        }
        let (acknowledged, rx) = oneshot::channel();
        let permit = Box::new(Permit {
            actor: ctx.actor.clone(),
            source: ctx.source.map(str::to_owned),
            action: ctx.action,
            operation: ctx.operation,
            revision: ctx.revision,
            scope: ctx.scope.clone(),
        });
        ctx.check()?;
        handle
            .commands
            .try_send(Command::Send {
                text,
                permit,
                acknowledged,
            })
            .map_err(|_| changed())?;
        timeout(Duration::from_secs(6), rx)
            .await
            .map_err(|_| unknown())?
            .map_err(|_| unknown())?
    }
}

fn valid(app: &Weak<App>, grant: Option<u64>, client: &Client) -> bool {
    let Some(app) = app.upgrade() else {
        return false;
    };
    grant.is_none_or(|version| {
        authority::Delegation::load(&app).is_ok_and(|d| d.revision == version)
    }) && client
        .route
        .as_ref()
        .is_none_or(|route| route.check().is_ok())
}

async fn supervise(
    app: Weak<App>,
    grant: Option<u64>,
    mut client: Client,
    state: Arc<Mutex<State>>,
    mut commands: mpsc::Receiver<Command>,
) {
    let mut turn = String::new();
    let mut acknowledged = None;
    let mut tick = interval(Duration::from_secs(1));
    let mut activity = Instant::now();
    let reason = loop {
        tokio::select! {
            biased;
            message = commands.recv() => match message {
                None => break "host_stopped",
                Some(Command::Stop(reply)) => {
                    acknowledged = Some(reply);
                    break "stopped";
                }
                Some(Command::Send { text, permit, acknowledged }) => {
                    if !turn.is_empty() || !valid(&app, grant, &client) {
                        break "changed";
                    }
                    if acknowledged.is_closed() || permit.check(&app).is_err() {
                        let _ = acknowledged.send(Err(denied()));
                        continue;
                    }
                    let Ok(id) = client.turn(&text).await else { break "unconfirmed" };
                    turn = id;
                    activity = Instant::now();
                    let Ok(mut state) = state.lock() else { return };
                    state.run.busy = true;
                    state.run.turns += 1;
                    state.history.push("user", &text);
                    let _ = acknowledged.send(Ok(()));
                }
            },
            _ = tick.tick() => {
                if !valid(&app, grant, &client) {
                    break "changed";
                }
                if !turn.is_empty() && activity.elapsed() >= Duration::from_secs(600) {
                    break "timeout";
                }
            }
            _ = client.child.wait() => break "exited",
            frame = client.output.recv() => {
                let Some(frame) = frame else { break "exited" };
                match protocol::project(&frame, &client.thread, &turn) {
                    Ok(Event::Text(text)) => {
                        let Ok(mut state) = state.lock() else { return };
                        state.history.push("assistant", text);
                    }
                    Ok(Event::Completed(ok)) => {
                        let Ok(mut state) = state.lock() else { return };
                        state.run.busy = false;
                        turn.clear();
                        if !ok {
                            state.history.push("status", "本轮未完成，未自动重试。");
                        }
                    }
                    Ok(Event::Skip) => {}
                    Err(_) => break "unsupported",
                }
            }
        }
    };
    let status = client.close().await;
    drop(client);
    let Ok(mut state) = state.lock() else { return };
    state.run.running = false;
    state.run.busy = false;
    state.run.stopped_at = Some(now());
    state.run.exit_code = status.and_then(|s| s.code());
    state.run.signal = status.and_then(|s| s.signal());
    state.run.reason = Some(reason);
    if reason == "changed" {
        state.history = History::default();
    }
    state
        .history
        .push("status", "客户端已退出，重新启动将创建新会话。");
    if let Some(reply) = acknowledged
        && status.is_some()
    {
        let _ = reply.send(());
    }
}
