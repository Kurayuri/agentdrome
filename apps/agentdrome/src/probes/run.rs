use super::*;

struct Eligible {
    target: evidence::Target,
    windows: Option<evidence::Decision>,
}

async fn eligible(app: &App, state: &State, plan: &Plan, generation: u64) -> Outcome<Eligible> {
    let kind = plan.config.kind;
    // Do not even ask a different CLI to read the current identity. Recheck
    // on launch as well, after the final account and quota evidence.
    if evidence::native(kind).await? != plan.native {
        return Err(unavailable("program_changed"));
    }
    let target = evidence::current(app, kind, generation).await?;
    if target.pool != plan.pool || target.revision != plan.revision {
        return Err(unavailable("target_changed"));
    }
    let windows = match kind {
        Kind::Kicker => {
            Some(evidence::check(app, &target, state.windows(&plan.pool), generation).await?)
        }
        Kind::Lmfpd => None,
    };
    Ok(Eligible { target, windows })
}

fn reason(failure: &Fault) -> &'static str {
    match failure.message.as_str() {
        "program_changed" => "program_changed",
        "target_changed" => "target_changed",
        "stale_sample" => "stale_sample",
        "unverified" => "unverified",
        _ => "reader_unavailable",
    }
}

const UNKNOWN: (&str, &str) = ("unknown", "invalid_report");

/// Never let a failed command's stderr, an untrusted report, or its path
/// become part of the response, audit or the durable schedule.
async fn outcome(
    core: &Core,
    plan: &Plan,
    generation: u64,
    report: Option<Value>,
) -> (&'static str, String) {
    if evidence::verify(core, &plan.pool, generation)
        .await
        .is_err()
    {
        return ("unknown", "target_changed".into());
    }
    if plan.config.kind == Kind::Kicker && report.is_none() {
        return ("ok", String::new());
    }
    if plan.config.kind == Kind::Lmfpd
        && let Some(report) = report
    {
        let mut req = Kind::Lmfpd.action();
        req.input = json!({"requested_model":plan.config.model,"report":report});
        if let Ok(result) = core.builtin_query(&req, "lmfpd", generation).await
            && result["network"] == false
            && result["requested_model"] == plan.config.model
            && let Some(reason) = result["reason"].as_str()
            && !reason.is_empty()
            && reason.len() <= 48
            && reason.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
        {
            let status = match result["status"].as_str() {
                Some("match") => "match",
                Some("mismatch") => "mismatch",
                Some("inconclusive") => "inconclusive",
                _ => return (UNKNOWN.0, UNKNOWN.1.into()),
            };
            return (status, reason.into());
        }
    }
    (UNKNOWN.0, UNKNOWN.1.into())
}

impl Jobs {
    pub(super) async fn tick(
        &self,
        app: &App,
        kind: Kind,
        apply: bool,
        automatic: bool,
    ) -> Outcome<Value> {
        self.tick_checked(app, kind, apply, automatic, None).await
    }

    pub(super) async fn tick_checked(
        &self,
        app: &App,
        kind: Kind,
        apply: bool,
        automatic: bool,
        managed: Option<web::Manual<'_>>,
    ) -> Outcome<Value> {
        let hold = self.0.lock().await;
        let store = app.core.store();
        let mut state = State::load(store)?;
        let at = now();
        if automatic && !state.due(kind, at) {
            return Ok(Value::Null);
        }
        let Some(plan) = state.plan(kind).cloned() else {
            return Err(Fault::new("forbidden", "本机没有该任务的有效授权。"));
        };
        plan.config.validate()?;
        if plan.config.kind != kind {
            return Err(invalid());
        }
        let generation = app.core.generation().await;
        let blocked = state.blocked(kind, at);
        let decision = if blocked.is_none() {
            Some(eligible(app, &state, &plan, generation).await)
        } else {
            None
        };
        let stop = blocked.or_else(|| match &decision {
            Some(Err(error)) => Some(reason(error)),
            Some(Ok(eligible))
                if eligible
                    .windows
                    .as_ref()
                    .is_some_and(|w| w.candidates.is_empty()) =>
            {
                Some("no_window")
            }
            _ => None,
        });
        if let Some(manual) = &managed {
            let preview = web::run_view(
                kind,
                &state,
                &plan,
                stop,
                decision
                    .as_ref()
                    .and_then(|d| d.as_ref().ok())
                    .and_then(|d| d.windows.as_ref())
                    .map(|w| w.observed_at()),
            )?;
            if !apply {
                return Ok(preview);
            }
            if manual.guard != Some(&preview) {
                return Err(web::stale());
            }
            (manual.check)()?;
        }
        if !apply {
            return Ok(reply(
                false,
                json!({"kind":kind,"config":plan.config,"eligible":stop.is_none(),"reason":stop,
                                         "model_requests":stop.is_none()}),
            ));
        }
        if let Some(stop) = stop {
            if stop == "no_window"
                && let Some(Ok(Eligible {
                    windows: Some(w), ..
                })) = decision
            {
                state.observe(&plan.pool, w.windows, at)?;
            }
            if stop != "in_progress" {
                state.skip(store, kind, at, stop)?;
            }
            return Ok(reply(
                true,
                json!({"status":"skipped","kind":kind,"reason":stop}),
            ));
        }
        let approved = decision.ok_or_else(invalid)??;
        // Re-check the login after reading the ledger. Verify that no
        // scheduled reader was disabled or changed before the launch.
        let changed = if evidence::verify(&app.core, &approved.target.pool, generation)
            .await
            .is_err()
        {
            Some("target_changed")
        } else if let Some(windows) = &approved.windows
            && !windows
                .still_current(app, &approved.target, generation)
                .await
        {
            Some("stale_sample")
        } else {
            None
        };
        if let Some(reason) = changed {
            state.skip(store, kind, now(), reason)?;
            return Ok(reply(
                true,
                json!({"status":"skipped","kind":kind,"reason":reason}),
            ));
        }
        let (id, child) = evidence::admit(app, kind, generation, || {
            let started = now();
            if let Some(w) = approved.windows {
                if !(started.saturating_sub(300)..=started).contains(&w.observed_at())
                    || w.candidates.iter().any(|v| v.reset_at <= started)
                {
                    return Err(unavailable("stale_sample"));
                }
                state.observe(&plan.pool, w.windows, started)?;
            }
            if !crate::management::schedule::Lease::valid(store, kind.lease(), state.epoch(kind))? {
                return Err(web::stale());
            }
            if let Some(manual) = &managed {
                (manual.check)()?;
            }
            let id = state.reserve(store, kind, started)?;
            let child = plan.native.spawn(&plan.config.model);
            Ok((id, child))
        })
        .await?;
        // Future launches may be disabled immediately. Do not hold mutable
        // schedule state or the plugin registry across the model invocation.
        let gate = self.0.clone();
        let core = app.core.clone();
        drop(hold);
        // The invoking CLI can disconnect while its child is still running.
        // Own the result and receipt in an independent task until completion.
        let receipt = id.clone();
        let task = tokio::spawn(async move {
            let (status, reason) = match child {
                Err(_) => ("unknown", "launch_failed".to_owned()),
                Ok(child) => {
                    let owner = core.clone();
                    match tokio::task::spawn_blocking(move || {
                        let _owner = owner;
                        child.wait()
                    })
                    .await
                    {
                        Ok(Ok(report)) => outcome(&core, &plan, generation, report).await,
                        _ => ("unknown", "interrupted".to_owned()),
                    }
                }
            };
            let _hold = gate.lock().await;
            let store = core.store();
            State::load(store)?.finish(store, &id, status, &reason)?;
            Ok(reply(
                true,
                json!({"status":status,"reason":reason,"operation_id":id,"kind":kind}),
            ))
        });
        if managed.is_some() {
            // Release the console admission gate. A paid model may take
            // minutes; cancellation must be able to disarm future checks.
            return Ok(json!({"operation_id":receipt,"kind":kind,"status":"running"}));
        }
        task.await.map_err(|_| unavailable("interrupted"))?
    }
}
