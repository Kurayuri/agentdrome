//! Execution of an already selected implementation. The host owns authorization,
//! dependency resolution, deadlines and schema validation across all backends.
use crate::{
    builtin::Builtin,
    process::{self, Process},
};
use agentdrome_contracts::{Call, Fault, Manifest, Outcome};
use serde_json::Value;
use std::path::Path;

pub(crate) enum Backend<'a> {
    ProcessV1(&'a Path),
    Builtin(&'a Builtin),
}

pub(crate) struct Launch<'a> {
    pub home: &'a Path,
    pub plugin: &'a str,
    pub extra_env: &'a [&'a str],
    pub call: &'a Call,
    pub resolved: Value,
}

impl Backend<'_> {
    pub async fn discover(self, home: &Path) -> Outcome<Manifest> {
        match self {
            Self::ProcessV1(exe) => process::describe(exe, home).await,
            Self::Builtin(_) => Err(Fault::new(
                "plugin_unavailable",
                "Builtin manifest must be supplied by the distribution",
            )),
        }
    }

    /// Return immediately after dispatch. A failure after this point cannot
    /// establish that the handler left external state unchanged.
    pub async fn invoke(self, launch: Launch<'_>) -> Outcome<Session> {
        match self {
            Self::ProcessV1(exe) => {
                let mut p = Process::spawn(exe, launch.home, launch.plugin, launch.extra_env)?;
                p.invoke(launch.call, launch.resolved).await?;
                Ok(Session::ProcessV1(Box::new(p)))
            }
            Self::Builtin(code) => code.invoke(launch.call).await.map(Session::Builtin),
        }
    }
}

/// A callback keeps its invocation alive while the host awaits a child call.
/// Dropping the future drops the session, including any live child process.
pub(crate) enum Session {
    ProcessV1(Box<Process>),
    Builtin(Value),
}

pub(crate) enum Event {
    Complete(Value),
    Emit(Session, Value),
    Request {
        next: Session,
        id: Value,
        params: Value,
        batch: bool,
    },
}

impl Session {
    /// Only a nonterminal event can be resumed.
    pub async fn next(self) -> Outcome<Event> {
        match self {
            Self::ProcessV1(process) => process.next().await,
            Self::Builtin(value) => Ok(Event::Complete(value)),
        }
    }

    pub async fn respond(&mut self, id: Value, result: Outcome<Value>) -> Outcome<()> {
        match self {
            Self::ProcessV1(process) => process.respond(id, result).await,
            Self::Builtin(_) => Err(Fault::new(
                "plugin_protocol",
                "Builtin handlers do not issue callbacks",
            )),
        }
    }
}
