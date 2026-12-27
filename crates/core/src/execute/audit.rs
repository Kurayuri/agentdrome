//! One host-owned record per non-streaming root that reached Cordis. This is
//! not a management operation, a confirmation token, or an event for peers.
use crate::{Core, Origin};
use agentdrome_contracts::{Audit, Fault, Outcome};

const CHAIN_STATUS: &str = "cordis_chain";

impl Core {
    /// A chain can name private services and reveal a different application's
    /// activity. Only the owning host's CLI may read it, never a paired CLI.
    pub fn audit_for(&self, from: Origin) -> Outcome<Vec<Audit>> {
        self.store
            .recent_audit((from != Origin::Cli).then_some(CHAIN_STATUS))
            .map_err(|_| Fault::new("storage_error", "Could not read log"))
    }
}

#[cfg(target_os = "linux")]
pub(super) use trace::{Block, Trace, begin, blocked, finish};

#[cfg(target_os = "linux")]
mod trace {
    use super::{Audit, CHAIN_STATUS, Fault, Outcome};
    use crate::{
        execute::{Context, deadline},
        registry::Lease,
        storage::Store,
    };
    use agentdrome_contracts::{Call, ExecutionKind, Phase, now, valid_id};
    use serde::Serialize;
    use serde_json::Value;
    use std::sync::{Mutex, OnceLock};
    use tokio::{
        runtime::{Handle, RuntimeFlavor},
        time::Instant,
    };
    use uuid::Uuid;

    const MAX_STEPS: usize = 64;
    const MAX_BYTES: usize = 12 * 1024;

    // Native paths borrow their ancestors without copying any metadata. The
    // first Cordis call snapshots only the admitted path, not earlier siblings.
    pub(crate) struct Trace<'a> {
        store: &'a Store,
        root: &'a Call,
        chain: OnceLock<Box<Mutex<Chain>>>,
    }

    #[derive(Default)]
    struct Chain {
        delivery: Option<(Lease, Instant)>,
        steps: Vec<Step>,
        omitted: u64,
    }

    #[derive(Serialize)]
    struct Step {
        // The live RPC UUID is only a lookup key. Persist local ordinals.
        #[serde(skip)]
        source: Uuid,
        id: usize,
        parent: Option<usize>,
        plugin: String,
        capability: String,
        runtime: ExecutionKind,
        phase: Phase,
        status: &'static str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        blocked: Vec<Block>,
    }

    #[derive(Serialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    pub(crate) enum Block {
        Undeclared,
        Forbidden,
        Unavailable,
        Cycle,
        Depth,
    }

    fn identifier(s: &str) -> &str {
        if valid_id(s) { s } else { "" }
    }

    impl<'a> Trace<'a> {
        pub(crate) fn new(store: &'a Store, root: &'a Call) -> Self {
            Self {
                store,
                root,
                chain: OnceLock::new(),
            }
        }

        pub(crate) fn commit(&mut self, result: &Outcome<Value>) -> Outcome<()> {
            // A completed action must not be replayed to repair its audit.
            // Preserve the original failure when the action itself failed.
            let stored = self.persist();
            if result.is_err() {
                return Ok(());
            }
            let delivery = stored
                .map_err(|_| Fault::new("outcome_unknown", "Could not record the call chain"))?;
            // The recorded status describes execution. SQLite may have
            // waited for a writer after the final backend check. Never
            // return a result withdrawn during that additional interval.
            if let Some((lease, until)) = delivery {
                lease.check()?;
                if Instant::now() >= until {
                    return Err(deadline());
                }
            }
            Ok(())
        }

        fn persist(&mut self) -> anyhow::Result<Option<(Lease, Instant)>> {
            // Take exactly once, after all futures borrowing this trace have
            // gone away. No lock or plugin operation survives into SQLite.
            let Some(chain) = self.chain.take() else {
                return Ok(None);
            };
            let mut chain = chain.into_inner().unwrap_or_else(|e| e.into_inner());
            let delivery = chain.delivery.take();
            let entry = chain.record(self.root)?;
            // The store is exclusively owned and borrowed, not 'static. On
            // the server, hand the scheduler off during SQLite's bounded
            // writer wait. Single-thread executors have no such handoff.
            let write = || self.store.append(&entry);
            if Handle::try_current()
                .is_ok_and(|rt| rt.runtime_flavor() == RuntimeFlavor::MultiThread)
            {
                tokio::task::block_in_place(write)?;
            } else {
                write()?;
            }
            Ok(delivery)
        }
    }

    impl Drop for Trace<'_> {
        fn drop(&mut self) {
            // On cancellation unfinished steps retain their initial status.
            let _ = self.persist();
        }
    }

    impl Chain {
        fn enter(&mut self, context: &Context<'_>) {
            if context.parent.is_none() {
                self.delivery = Some((context.lease.clone(), context.deadline));
            }
            if self.steps.len() == MAX_STEPS {
                self.omitted = self.omitted.saturating_add(1);
                return;
            }
            if let Some(parent) = context.ancestor
                && !self.steps.iter().any(|step| step.source == parent.id)
            {
                self.enter(parent);
                if self.steps.len() == MAX_STEPS {
                    self.omitted = self.omitted.saturating_add(1);
                    return;
                }
            }
            let parent = context
                .parent
                .and_then(|id| self.steps.iter().position(|step| step.source == id));
            self.steps.push(Step {
                source: context.id,
                id: self.steps.len(),
                parent,
                plugin: identifier(context.plugin.id()).to_owned(),
                capability: identifier(&context.call.capability).to_owned(),
                runtime: context.plugin.execution_kind(),
                phase: context.call.phase.clone(),
                status: "cancelled",
                blocked: Vec::new(),
            });
        }

        fn record(mut self, root: &Call) -> anyhow::Result<Audit> {
            let Some(first) = self.steps.first() else {
                anyhow::bail!("Missing admitted root");
            };
            let mut entry = Audit {
                id: Uuid::new_v4().to_string(),
                operation: Some(Uuid::new_v4().to_string()),
                at: now(),
                capability: first.capability.clone(),
                app: identifier(&root.app).to_owned(),
                instance: identifier(&root.instance).to_owned(),
                plugin: first.plugin.clone(),
                status: CHAIN_STATUS.into(),
                message: String::new(),
            };
            // Bound the stored row including the escaping of its JSON message.
            // Retaining a prefix preserves every retained step's ancestors.
            loop {
                #[derive(Serialize)]
                struct Body<'a> {
                    format: u8,
                    node: &'a str,
                    steps: &'a [Step],
                    omitted: u64,
                }
                entry.message = serde_json::to_string(&Body {
                    format: 1,
                    node: identifier(&root.local_node),
                    steps: &self.steps,
                    omitted: self.omitted,
                })?;
                if serde_json::to_vec(&entry)?.len() <= MAX_BYTES {
                    return Ok(entry);
                }
                let keep = self.steps.len() / 2;
                anyhow::ensure!(keep > 0, "Call chain exceeds its audit limit");
                self.omitted = self
                    .omitted
                    .saturating_add((self.steps.len() - keep) as u64);
                self.steps.truncate(keep);
            }
        }
    }

    pub(crate) fn begin(context: &Context<'_>) {
        let Some(trace) = context.audit else { return };
        let chain = if context.plugin.execution_kind() == ExecutionKind::Cordis {
            trace.chain.get_or_init(Default::default)
        } else {
            let Some(chain) = trace.chain.get() else {
                return;
            };
            // A parallel native sibling may run after a Cordis branch. Its
            // service metadata is unrelated unless it too reaches Cordis.
            if !std::iter::successors(context.ancestor, |p| p.ancestor)
                .any(|p| p.plugin.execution_kind() == ExecutionKind::Cordis)
            {
                return;
            }
            chain
        };
        chain.lock().unwrap().enter(context);
    }

    fn update(context: &Context<'_>, change: impl FnOnce(&mut Step)) {
        let Some(chain) = context.audit.and_then(|trace| trace.chain.get()) else {
            return;
        };
        let mut chain = chain.lock().unwrap();
        if let Some(step) = chain.steps.iter_mut().find(|s| s.source == context.id) {
            change(step);
        }
    }

    // Denied callbacks have no admitted child. Do not persist their supplied
    // names, the rejected implementation, or any diagnostic from a plugin.
    pub(crate) fn blocked(context: &Context<'_>, reason: Block) {
        update(context, |step| {
            if !step.blocked.contains(&reason) {
                step.blocked.push(reason);
            }
        });
    }

    pub(crate) fn finish(context: &Context<'_>, result: &Outcome<Value>) {
        update(context, |step| {
            step.status = match result.as_ref().err().map(|fault| fault.code.as_str()) {
                None => "ok",
                Some("forbidden") => "forbidden",
                Some("busy" | "cordis_busy") => "busy",
                Some("plugin_timeout" | "cordis_timeout" | "timeout") => "timeout",
                Some("cancelled" | "cordis_cancelled") => "cancelled",
                Some("plugin_protocol" | "cordis_protocol") => "protocol",
                Some("plugin_error" | "cordis_invoke_failed") => "plugin_error",
                Some("invalid_request" | "size_limit") => "invalid",
                Some("conflict" | "unavailable" | "plugin_unavailable" | "cordis_unavailable") => {
                    "unavailable"
                }
                Some(_) => "failed",
            }
        });
    }

    #[test]
    fn long_identifiers_truncate_the_chain_without_orphans_or_live_ids() -> anyhow::Result<()> {
        let hidden = Uuid::new_v4();
        let name = "x".repeat(96);
        let root = Call {
            local_node: name.clone(),
            node: hidden.to_string(),
            hub_id: Some(hidden.to_string()),
            capability: name.clone(),
            app: name.clone(),
            instance: name.clone(),
            input: Value::String(hidden.to_string()),
            role: Default::default(),
            phase: Phase::Query,
            preview: None,
        };
        let mut chain = Chain::default();
        for id in 0..MAX_STEPS {
            chain.steps.push(Step {
                source: hidden,
                id,
                parent: id.checked_sub(1),
                plugin: name.clone(),
                capability: name.clone(),
                runtime: ExecutionKind::ProcessV1,
                phase: Phase::Query,
                status: "unavailable",
                blocked: vec![Block::Undeclared, Block::Forbidden],
            });
        }
        let entry = chain.record(&root)?;
        let json = serde_json::to_string(&entry)?;
        assert!(json.len() <= MAX_BYTES && !json.contains(&hidden.to_string()));
        let body: Value = serde_json::from_str(&entry.message)?;
        let steps = body["steps"].as_array().unwrap();
        assert!(!steps.is_empty() && steps.len() < MAX_STEPS);
        assert_eq!(body["omitted"], MAX_STEPS - steps.len());
        assert!(steps[0]["parent"].is_null());
        for (index, step) in steps.iter().enumerate().skip(1) {
            assert_eq!(step["parent"], index - 1);
        }
        Ok(())
    }
}
