use super::*;

// Exercise the journal separately from the transport so the test can advance
// a single operation past its deadline and interrupt it at durable admission.
static CHANGE: Action = Action::new("fixture.apply", "fixture", "fixture.write", Risk::Change);
const INPUT: &str = "private-input-701";
const GUARD: &str = "private-guard-702";
const OUTPUT: &str = "private-output-703";
const UPSTREAM: &str = "private-upstream-error-704";
const GENERATION: u64 = 5;

fn context<'a>(app: &'a App, actor: &'a Actor, scope: &'a Scope) -> Context<'a> {
    Context {
        app,
        actor,
        scope,
        action: &CHANGE,
        revision: 3,
        operation: Uuid::new_v4(),
        source: Some("fixture-link"),
    }
}

fn preview(journal: &mut Journal, ctx: &Context<'_>) -> Result<String> {
    let reply = journal.preview(
        ctx,
        GENERATION,
        json!({"private":INPUT}),
        Plan::new(json!({"setting":2}), json!({"sensitive":GUARD})),
    )?;
    assert_eq!(reply["operation"]["node"], ctx.app.core.node.id);
    assert_eq!(reply["operation"]["id"], ctx.operation.to_string());
    assert!(!reply.to_string().contains(INPUT) && !reply.to_string().contains(GUARD));
    let ticket = reply["ticket"].as_str().unwrap();
    assert_eq!(ticket.len(), 64);
    Ok(ticket.into())
}

#[tokio::test]
async fn receipt_is_bound_to_actor_session_ticket_generation_and_target_link() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "bound", Role::Node).await?;
    let store = app.core.store();
    let issuer = Uuid::new_v4().to_string();
    let owner = actor(&issuer);
    let scope = Scope::default();
    let ctx = context(&app, &owner, &scope);
    let mut journal = app.management.journal()?;
    let ticket = preview(&mut journal, &ctx)?;
    let other = preview(&mut journal, &context(&app, &owner, &scope))?;
    assert_eq!(error(journal.start(&ctx, GENERATION, &other)), "forbidden");
    let mut intruder = actor(&issuer);
    assert_eq!(error(journal.get(&intruder, ctx.operation)), "not_found");
    assert!(journal.list(&intruder).next().is_none());
    intruder.owner = owner.owner.clone();
    assert_eq!(
        error(journal.start(
            &Context {
                actor: &intruder,
                ..ctx
            },
            GENERATION,
            &ticket
        )),
        "forbidden"
    );
    intruder.session.clone_from(&owner.session);
    intruder.generation += 1;
    assert_eq!(
        error(journal.start(
            &Context {
                actor: &intruder,
                ..ctx
            },
            GENERATION,
            &ticket
        )),
        "forbidden"
    );
    let pending = journal
        .start(&ctx, GENERATION, &ticket)?
        .expect("first admission");
    assert_eq!(pending.input["private"], INPUT);
    assert_eq!(pending.plan.guard["sensitive"], GUARD);
    let running = journal.start(&ctx, GENERATION, &ticket)?.err().unwrap();
    assert_eq!(running["operation"]["state"], "running");
    assert_eq!(
        error(journal.cancel(store, &owner, ctx.operation)),
        "conflict"
    );
    let result = journal.finish(store, ctx.operation, Ok(json!({"data":OUTPUT})))?;
    assert_eq!(
        journal.start(&ctx, GENERATION, &ticket)?.err().unwrap(),
        result
    );
    for (revision, generation, source) in [
        (ctx.revision + 1, GENERATION, ctx.source),
        (ctx.revision, GENERATION + 1, ctx.source),
        (ctx.revision, GENERATION, Some("reconnected")),
    ] {
        let changed = Context {
            revision,
            source,
            ..ctx
        };
        let row = journal.start(&changed, generation, &ticket)?.err().unwrap();
        assert_eq!(row["operation"]["state"], "succeeded");
        assert!(row.get("result").is_none());
        let draft = context(&app, &owner, &scope);
        let token = preview(&mut journal, &draft)?;
        let stale = Context {
            revision,
            source,
            ..draft
        };
        assert_eq!(error(journal.start(&stale, generation, &token)), "conflict");
        assert_eq!(journal.get(&owner, draft.operation)?.state, State::Failed);
    }
    journal
        .live
        .get_mut(&ctx.operation)
        .unwrap()
        .result
        .as_mut()
        .unwrap()
        .2 = Instant::now();
    assert!(
        journal
            .start(&ctx, GENERATION, &ticket)?
            .err()
            .unwrap()
            .get("result")
            .is_none()
    );
    let history = json!([store.get::<Value>(KEY)?, store.audit()?]).to_string();
    for secret in [&ticket, &owner.session, INPUT, GUARD, OUTPUT] {
        assert!(!history.contains(secret));
    }
    Ok(())
}

#[tokio::test]
async fn timeout_and_cancellation_retire_drafts_without_execution() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "expiry", Role::Node).await?;
    let store = app.core.store();
    let owner = actor(&Uuid::new_v4().to_string());
    let scope = Scope::default();
    let mut journal = app.management.journal()?;
    for wall in [true, false] {
        let ctx = context(&app, &owner, &scope);
        let ticket = preview(&mut journal, &ctx)?;
        if wall {
            journal.entries.back_mut().unwrap().record.expires_at = now();
        } else {
            journal
                .live
                .get_mut(&ctx.operation)
                .unwrap()
                .pending
                .as_mut()
                .unwrap()
                .deadline = Instant::now();
        }
        assert_eq!(error(journal.start(&ctx, GENERATION, &ticket)), "expired");
        journal.prune(store)?;
        assert_eq!(journal.get(&owner, ctx.operation)?.state, State::Expired);
        assert!(!journal.live.contains_key(&ctx.operation));
    }
    let ctx = context(&app, &owner, &scope);
    let ticket = preview(&mut journal, &ctx)?;
    let cancelled = journal.cancel(store, &owner, ctx.operation)?;
    assert_eq!(cancelled, journal.cancel(store, &owner, ctx.operation)?);
    assert_eq!(error(journal.start(&ctx, GENERATION, &ticket)), "expired");
    assert!(!store.audit()?.iter().any(|e| e.status == "started"));
    Ok(())
}

#[tokio::test]
async fn restart_keeps_metadata_and_marks_interrupted_work_unknown_without_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = actor(&Uuid::new_v4().to_string());
    let scope = Scope::default();
    let (open, interrupted, ticket) = {
        let app = host(&temp, "restart", Role::Node).await?;
        let mut journal = app.management.journal()?;
        let open = context(&app, &owner, &scope);
        preview(&mut journal, &open)?;
        let running = context(&app, &owner, &scope);
        let ticket = preview(&mut journal, &running)?;
        assert!(journal.start(&running, GENERATION, &ticket)?.is_ok());
        (open.operation, running.operation, ticket)
    };
    for _ in 0..2 {
        let app = host(&temp, "restart", Role::Node).await?;
        let mut journal = app.management.journal()?;
        assert_eq!(journal.get(&owner, open)?.state, State::Expired);
        assert_eq!(journal.get(&owner, interrupted)?.state, State::Unknown);
        let ctx = Context {
            operation: interrupted,
            ..context(&app, &owner, &scope)
        };
        assert_eq!(error(journal.start(&ctx, GENERATION, &ticket)), "expired");
        let history = app.core.store().audit()?;
        let id = interrupted.to_string();
        let phases: Vec<_> = history
            .iter()
            .rev()
            .filter(|e| e.operation.as_deref() == Some(&id))
            .map(|e| e.status.as_str())
            .collect();
        assert_eq!(phases, ["preview", "started", "unknown"]);
    }
    Ok(())
}

#[tokio::test]
async fn failures_and_lost_replies_only_persist_controlled_categories() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "result", Role::Node).await?;
    let owner = actor(&Uuid::new_v4().to_string());
    let scope = Scope::default();
    let store = app.core.store();
    let mut journal = app.management.journal()?;
    for (code, category, state) in [
        ("offline", "offline", State::Unknown),
        ("plugin_timeout", "plugin_timeout", State::Unknown),
        ("storage_error", "storage_error", State::Unknown),
        ("outcome_unknown", "outcome_unknown", State::Unknown),
        ("conflict", "conflict", State::Failed),
        (
            "reauthentication_required",
            "reauthentication_required",
            State::Failed,
        ),
        (UPSTREAM, "operation_failed", State::Failed),
    ] {
        let ctx = context(&app, &owner, &scope);
        let ticket = preview(&mut journal, &ctx)?;
        assert!(journal.start(&ctx, GENERATION, &ticket)?.is_ok());
        let reply = journal.finish(store, ctx.operation, Err(Fault::new(code, UPSTREAM)))?;
        assert_eq!(reply["operation"]["error"], category);
        assert_eq!(journal.get(&owner, ctx.operation)?.state, state);
        assert_eq!(
            journal.start(&ctx, GENERATION, &ticket)?.err().unwrap(),
            reply
        );
    }
    let history = json!([store.get::<Value>(KEY)?, store.audit()?]).to_string();
    for secret in [INPUT, GUARD, UPSTREAM] {
        assert!(!history.contains(secret));
    }
    Ok(())
}

#[tokio::test]
async fn a_lost_terminal_audit_write_is_unknown_immediately_and_after_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = actor(&Uuid::new_v4().to_string());
    let scope = Scope::default();
    let id = {
        let app = host(&temp, "interruption", Role::Node).await?;
        let store = app.core.store();
        let ctx = context(&app, &owner, &scope);
        let mut journal = app.management.journal()?;
        let ticket = preview(&mut journal, &ctx)?;
        assert!(journal.start(&ctx, GENERATION, &ticket)?.is_ok());
        // Inject one isolated SQLite failure after admission. No live host
        // state is involved and no operation metadata is rewritten by hand.
        let database = rusqlite::Connection::open(store.home().join("host.sqlite3"))?;
        database.execute_batch(
            "CREATE TRIGGER reject_terminal BEFORE INSERT ON kv
             WHEN NEW.k='management.operations.v1'
             BEGIN SELECT RAISE(ABORT, 'test interruption'); END;",
        )?;
        let outcome = journal.finish(store, ctx.operation, Ok(json!({"value":OUTPUT})));
        assert_eq!(error(outcome), "outcome_unknown");
        assert_eq!(journal.get(&owner, ctx.operation)?.state, State::Unknown);
        let duplicate = journal.start(&ctx, GENERATION, &ticket)?.err().unwrap();
        assert_eq!(duplicate["operation"]["state"], "unknown");
        assert!(duplicate.get("result").is_none());
        database.execute_batch("DROP TRIGGER reject_terminal")?;
        ctx.operation
    };
    let reopened = host(&temp, "interruption", Role::Node).await?;
    assert_eq!(
        reopened.management.journal()?.get(&owner, id)?.state,
        State::Unknown
    );
    assert!(!serde_json::to_string(&reopened.core.store().audit()?)?.contains(OUTPUT));
    Ok(())
}

#[tokio::test]
async fn invitation_confirmation_never_reissues_a_secret() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let app = host(&temp, "one-time", Role::Hub).await?;
    let owner = actor(&app.core.node.id);
    let scope = Scope::default();
    let mut ctx = context(&app, &owner, &scope);
    ctx.action = management::lookup("pairing.invite")?.1;
    let mut journal = app.management.journal()?;
    let ticket = preview(&mut journal, &ctx)?;
    assert!(journal.start(&ctx, GENERATION, &ticket)?.is_ok());
    let result = journal.finish(app.core.store(), ctx.operation, Ok(json!({"code":OUTPUT})))?;
    assert_eq!(result["result"]["code"], OUTPUT);
    let repeated = journal.start(&ctx, GENERATION, &ticket)?.err().unwrap();
    assert_eq!(repeated["operation"], result["operation"]);
    assert!(repeated.get("result").is_none());
    Ok(())
}
