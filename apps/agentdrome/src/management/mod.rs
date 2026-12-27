//! Typed, target-owned Web operations. All side effects pass through a
//! target-issued, single-use preview. Nothing here dispatches a CLI request.
mod authority;
mod catalog;
mod chunks;
mod collection;
mod contract;
mod delegation;
mod handoff;
mod instances;
mod journal;
mod ledger;
mod login;
mod notifications;
mod pairing;
mod plugins;
mod pricing;
mod probes;
mod providers;
mod refresh;
pub(crate) mod schedule;
mod services;
mod sessions;
mod updates;

use crate::{
    host::{App, invalid},
    identity::{Admin, Identity},
    local::Controls,
};
use agentdrome_contracts::{Fault, Outcome, Role, now};
use agentdrome_core::Store;
use contract::{
    Action, Actor, Command, Context, METHOD, Module, Relay, Request, Scope, VERSION, decode,
};
use futures_util::FutureExt;
use journal::{Journal, Record};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use uuid::Uuid;

pub use contract::METHOD as RPC;

fn modules() -> &'static [&'static dyn Module] {
    &[
        &collection::Collection,
        &catalog::Catalog,
        &delegation::Delegates,
        &pairing::Pairing,
        &login::Login,
        &instances::Instances,
        &providers::Providers,
        &handoff::Handoff,
        &pricing::Pricing,
        &probes::Probes,
        &refresh::Refresh,
        &ledger::Ledger,
        &notifications::Notifications,
        &services::Services,
        &updates::Updates,
        &sessions::Sessions,
        &plugins::Plugins,
    ]
}

fn lookup(id: &str) -> Outcome<(&'static dyn Module, &'static Action)> {
    if !crate::supervisor::allows(id) {
        return Err(Fault::new(
            "unavailable",
            "Only service and recovery management available while stopped",
        ));
    }
    modules()
        .iter()
        .find_map(|m| m.actions().iter().find(|a| a.id == id).map(|a| (*m, a)))
        .ok_or_else(|| Fault::new("unsupported", "Unknown management action"))
}

fn denied() -> Fault {
    Fault::new("forbidden", "Administrator or target delegation required")
}
fn storage(_: impl Sized) -> Fault {
    Fault::new("storage_error", "Cannot read management state")
}
fn unavailable() -> Fault {
    Fault::new("unavailable", "Management requires a running service")
}

struct Console {
    app: Weak<App>,
    controls: Arc<Controls>,
    identity: Arc<Identity>,
    proxy: Arc<crate::proxy::Proxy>,
}

pub struct Management {
    console: OnceLock<Console>,
    journal: Mutex<Journal>,
    pairing: pairing::State,
    login: login::Sessions,
    instances: instances::Runtime,
    sessions: sessions::Access,
    uploads: plugins::Uploads,
    catalog_uploads: plugins::Uploads,
    pricing_uploads: plugins::Uploads,
    permits: Semaphore,
    // Orders admission with grant changes. Underlying handlers also check the
    // specific resource revision they are about to change.
    mutation: Arc<AsyncMutex<()>>,
}

impl Management {
    pub fn open(store: &Store) -> anyhow::Result<Self> {
        Ok(Self {
            console: OnceLock::new(),
            journal: Mutex::new(Journal::open(store)?),
            pairing: Default::default(),
            login: Default::default(),
            instances: Default::default(),
            sessions: Default::default(),
            uploads: Default::default(),
            catalog_uploads: Default::default(),
            pricing_uploads: Default::default(),
            permits: Semaphore::new(24),
            mutation: Arc::new(AsyncMutex::new(())),
        })
    }

    pub fn attach(
        &self,
        app: &Arc<App>,
        controls: Arc<Controls>,
        identity: Arc<Identity>,
        proxy: Arc<crate::proxy::Proxy>,
    ) -> anyhow::Result<()> {
        self.console
            .set(Console {
                app: Arc::downgrade(app),
                controls,
                identity,
                proxy,
            })
            .map_err(|_| anyhow::anyhow!("console is already running"))?;
        let weak = Arc::downgrade(app);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                let Some(app) = weak.upgrade() else { break };
                app.management.uploads.prune();
                app.management.catalog_uploads.prune();
                app.management.pricing_uploads.prune();
                if let Ok(mut journal) = app.management.journal() {
                    let _ = journal.prune(app.core.store());
                }
            }
        });
        Ok(())
    }

    fn console(&self) -> Outcome<&Console> {
        self.console.get().ok_or_else(unavailable)
    }

    fn journal(&self) -> Outcome<MutexGuard<'_, Journal>> {
        self.journal.lock().map_err(storage)
    }
}

/// As soon as an admin is registered or the node has an explicit grant,
/// neither a local browser nor a paired hub may use generic writes.
/// A revoked grant retains its destination and cannot re-enable writes.
pub fn restrict_legacy(app: &App) -> Outcome<bool> {
    Ok(app
        .core
        .store()
        .get::<Value>("console.identity.v1")
        .map_err(storage)?
        .is_some()
        || authority::Delegation::load(app)?.destination.is_some())
}

fn check_request(req: &Request) -> Outcome<()> {
    if req.version != VERSION {
        return Err(Fault::new(
            "upgrade_required",
            "Management protocol v1 requires Agentdrome 0.3 or later",
        ));
    }
    if Uuid::parse_str(&req.node).is_err() {
        return Err(invalid());
    }
    Ok(())
}

/// The caller cannot nominate a principal. Even a valid browser credential
/// only authenticates to its own hub and is never sent on the peer link.
pub async fn web(app: &App, admin: Admin, data: Value) -> Outcome<Value> {
    let request: Request = decode(data)?;
    check_request(&request)?;
    // The batch coordinator is the sole issuer of upgrade previews. A browser
    // cannot directly create one and bypass the pilot or rollback checks.
    if matches!(&request.command, Command::Preview { action, .. } if action == "updates.target") {
        return Err(denied());
    }
    let actor = Actor::local(app, &admin);
    let console = app.management.console()?;
    console.identity.check(&admin, false)?;
    if request.node == app.core.node.id {
        return target(app, actor, request).await;
    }
    if app.core.node.role != Role::Hub {
        return Err(denied());
    }
    relay(app, actor, request).await
}

async fn forward_update(ctx: &Context<'_>, node: &str, command: Command) -> Outcome<Value> {
    let app = ctx.app;
    if !ctx.actor.local_to(app)
        || ctx.source.is_some()
        || app.core.node.role != Role::Hub
        || node == app.core.node.id
        || !ctx.action.id.starts_with("updates.")
    {
        return Err(denied());
    }
    match &command {
        Command::Query { action, .. } if action == "updates.status" => {}
        Command::Preview { action, .. } if action == "updates.target" => {}
        Command::Confirm { .. } => ctx.check()?,
        Command::Cancel { .. } => {}
        _ => return Err(denied()),
    }
    let request = Request {
        node: node.into(),
        version: VERSION,
        command,
    };
    check_request(&request)?;
    relay(app, ctx.actor.clone(), request).await
}

/// Bind both ends to the live sessions during the entire exchange, including
/// the response. Never retry an interrupted change on a replacement link.
async fn relay(app: &App, actor: Actor, request: Request) -> Outcome<Value> {
    let admin = actor.admin();
    let console = app.management.console()?;
    console.identity.check(&admin, false)?;
    let node = request.node.clone();
    let session = app
        .network
        .session_id(&node)
        .ok_or_else(|| Fault::new("offline", "Node offline. Nothing queued."))?;
    let discover = matches!(request.command, Command::Discover {});
    let message = agentdrome_transport::Request::new(METHOD, json!(Relay { actor, request }));
    let reply = app
        .network
        .call_session(&node, &session, message, None)
        .await;
    console.identity.check(&admin, false)?;
    if app.network.session_id(&node).as_ref() != Some(&session) {
        return Err(Fault::new(
            "outcome_unknown",
            "Connection changed. Read the target operation status.",
        ));
    }
    let response = match reply {
        Err(error) if discover && error.code == "forbidden" => {
            return Err(Fault::new(
                "not_delegated",
                "Target requires explicit delegation and Agentdrome 0.3",
            ));
        }
        value => value?,
    };
    if response["node"] != node || response["version"] != VERSION {
        return Err(Fault::new("identity_mismatch", "Invalid management reply"));
    }
    Ok(response)
}

pub async fn peer(app: &App, peer: &str, data: Value) -> Outcome<Value> {
    if app.core.node.role != Role::Node || app.network.hub().as_deref() != Some(peer) {
        return Err(denied());
    }
    let Relay { actor, request } = decode(data)?;
    check_request(&request)?;
    actor.validate_peer(peer)?;
    target(app, actor, request).await
}

fn accessible(grant: Option<&authority::Delegation>, record: &Record) -> bool {
    lookup(&record.action)
        .is_ok_and(|(_, action)| grant.is_none_or(|g| g.permits(action, &record.scope)))
}

async fn target(app: &App, actor: Actor, req: Request) -> Outcome<Value> {
    if req.node != app.core.node.id {
        return Err(denied());
    }
    let source = if actor.local_to(app) {
        None
    } else {
        Some(
            app.network
                .session_id(&actor.owner.issuer)
                .ok_or_else(denied)?,
        )
    };
    let service = &app.management;
    let _permit = service
        .permits
        .try_acquire()
        .map_err(|_| Fault::new("busy", "Management queue full"))?;
    let grant = authority::current(app, &actor)?;
    service.journal()?.prune(app.core.store())?;
    let mut reply = match req.command {
        Command::Discover {} => {
            let actions = modules()
                .iter()
                .flat_map(|m| m.actions())
                .filter(|a| crate::supervisor::allows(a.id))
                .filter(|a| actor.local_to(app) || !a.local_only)
                .map(|a| a.description(authority::visible(grant.as_ref(), a)))
                .collect::<Vec<_>>();
            json!({"actions":actions, "generation":app.core.generation().await,
                "delegation":grant, "maintenance":crate::supervisor::maintenance(), "host_version":env!("CARGO_PKG_VERSION")})
        }
        Command::List {} => {
            let journal = service.journal()?;
            let rows: Vec<_> = journal
                .list(&actor)
                .filter(|row| accessible(grant.as_ref(), row))
                .take(100)
                .collect();
            json!({"operations":rows})
        }
        Command::Get { id } | Command::Cancel { id } => {
            let mut dependent = None;
            let response = {
                let mut journal = service.journal()?;
                let row = journal.get(&actor, id)?;
                if !accessible(grant.as_ref(), row) {
                    return Err(denied());
                }
                if matches!(req.command, Command::Cancel { .. }) {
                    if row.action == "updates.wave" && actor.local_to(app) {
                        dependent = journal.pending(&actor, id).and_then(updates::cancellation);
                    }
                    journal.cancel(app.core.store(), &actor, id)?
                } else {
                    json!({"operation":row})
                }
            };
            if let Some(child) = dependent {
                child.cancel(app, &actor, id).await;
            }
            response
        }
        Command::Query { action, input } => {
            let (module, action) = lookup(&action)?;
            if !action.query() {
                return Err(invalid());
            }
            let scope = Scope::from_input(action, &input)?;
            let revision = authority::authorize(app, &actor, action, &scope, true)?;
            let ctx = Context {
                app,
                actor: &actor,
                source: source.as_deref(),
                operation: Uuid::new_v4(),
                scope: &scope,
                action,
                revision,
            };
            let result = module.query(&ctx, input).await?;
            ctx.check()?;
            json!({"result":result})
        }
        Command::Preview { action, input } => {
            let (module, action) = lookup(&action)?;
            if action.query() {
                return Err(invalid());
            }
            let scope = Scope::from_input(action, &input)?;
            let revision = authority::authorize(app, &actor, action, &scope, false)?;
            let ctx = Context {
                app,
                actor: &actor,
                source: source.as_deref(),
                operation: Uuid::new_v4(),
                scope: &scope,
                action,
                revision,
            };
            let generation = app.core.generation().await;
            let plan = module.preview(&ctx, input.clone()).await?;
            if app.core.generation().await != generation
                || authority::authorize(app, &actor, action, &scope, false)? != revision
            {
                return Err(contract::changed());
            }
            service.journal()?.preview(&ctx, generation, input, plan)?
        }
        Command::Upload { id, offset, data } => {
            chunks::Channel::Plugin.receive(app, &actor, source.as_deref(), id, offset, data)?
        }
        Command::CatalogUpload {
            app: application,
            id,
            offset,
            data,
        } => chunks::Channel::Catalog(application).receive(
            app,
            &actor,
            source.as_deref(),
            id,
            offset,
            data,
        )?,
        Command::PricingUpload { id, offset, data } => {
            chunks::Channel::Pricing.receive(app, &actor, source.as_deref(), id, offset, data)?
        }
        Command::Confirm { id, ticket } => {
            let app = service.console()?.app.upgrade().ok_or_else(unavailable)?;
            confirm(app, actor, id, ticket, source).await?
        }
    };
    reply["node"] = json!(app.core.node.id);
    reply["version"] = json!(VERSION);
    reply["observed_at"] = json!(now());
    Ok(reply)
}

async fn confirm(
    app: Arc<App>,
    actor: Actor,
    id: Uuid,
    ticket: String,
    source: Option<String>,
) -> Outcome<Value> {
    let service = &app.management;
    // Waiting is cancellable. Detach only after durable admission, so a
    // disconnect cannot start a queued write or stop one already in progress.
    let gate = service.mutation.clone().lock_owned().await;
    let record = service.journal()?.get(&actor, id)?.clone();
    let (module, action) = lookup(&record.action)?;
    let revision = authority::authorize(&app, &actor, action, &record.scope, true)?;
    let ctx = Context {
        app: &app,
        actor: &actor,
        source: source.as_deref(),
        operation: id,
        scope: &record.scope,
        action,
        revision,
    };
    let generation = app.core.generation().await;
    ctx.check()?;
    let pending = match service.journal()?.start(&ctx, generation, &ticket)? {
        Ok(pending) => pending,
        Err(view) => return Ok(view),
    };
    let unknown = || Fault::new("outcome_unknown", "Verify the operation ID on the target");
    tokio::spawn(async move {
        let _gate = gate;
        let ctx = Context {
            app: &app,
            actor: &actor,
            operation: id,
            scope: &record.scope,
            source: source.as_deref(),
            action,
            revision,
        };
        let result = std::panic::AssertUnwindSafe(async {
            ctx.check()?;
            module.apply(&ctx, pending.input, pending.plan).await
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(unknown()));
        let response = app
            .management
            .journal()?
            .finish(app.core.store(), id, result)?;
        if (action.id.starts_with("service.") || action.id.starts_with("updates."))
            && response["operation"]["state"] == "succeeded"
        {
            crate::supervisor::recorded(id).await;
        }
        ctx.check()?;
        Ok(response)
    })
    .await
    .map_err(|_| unknown())?
}
