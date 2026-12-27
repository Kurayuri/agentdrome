//! Bounded projections over the existing two probe lanes. No CLI flags,
//! arbitrary executable, default credentials or report are exposed here.
use super::{App, Arm, Jobs, Kind, Outcome, Plan, State, evidence, invalid, now};
use crate::management::schedule::Lease;
use agentdrome_contracts::Fault;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn stale() -> Fault {
    Fault::new(
        "conflict",
        "Check the current probe plan and allowance again",
    )
}
fn digest(data: &impl serde::Serialize) -> Outcome<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(data).map_err(|_| invalid())?)
    ))
}

pub(super) struct Manual<'a> {
    pub guard: Option<&'a Value>,
    pub check: &'a (dyn Fn() -> Outcome<()> + Send + Sync),
}

pub(super) fn run_view(
    kind: Kind,
    state: &State,
    plan: &Plan,
    stop: Option<&str>,
    sample: Option<i64>,
) -> Outcome<Value> {
    let epoch = state.epoch(kind);
    let jobs = state.view(now());
    let row = jobs["jobs"]
        .as_array()
        .and_then(|jobs| jobs.iter().find(|j| j["kind"] == json!(kind)))
        .ok_or_else(invalid)?;
    Ok(
        json!({"epoch":epoch, "config":plan.config,"digest":digest(plan)?,
        "runs_today":row["runs_today"], "reserved_microusd":row["reserved_microusd"],
        "sample_at":sample, "reason":stop,"model_requests":stop.is_none()}),
    )
}

impl Jobs {
    pub(crate) async fn window(&self, app: &App) -> Outcome<Value> {
        let _gate = self.0.lock().await;
        let state = State::load(app.core.store())?;
        let generation = app.core.generation().await;
        let target = evidence::current(app, Kind::Kicker, generation).await?;
        let decision =
            evidence::check(app, &target, state.windows(&target.pool), generation).await?;
        Ok(
            json!({"observed_at":decision.observed_at(),"count":decision.windows.len(),
            "candidates":decision.candidates.iter().map(|w|w.reset_at).collect::<Vec<_>>(),
            "network":false,"model_requests":false}),
        )
    }

    pub(crate) async fn managed_run(
        &self,
        app: &App,
        kind: Kind,
        approved: Option<&Value>,
        check: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        self.tick_checked(
            app,
            kind,
            approved.is_some(),
            false,
            Some(Manual {
                guard: approved,
                check: &check,
            }),
        )
        .await
    }

    pub(crate) async fn managed_arm(
        &self,
        app: &App,
        config: Arm,
        approved: Option<&Value>,
        authorize: impl FnOnce(u64) -> Outcome<Option<Lease>> + Send,
    ) -> Outcome<Value> {
        let _gate = self.0.lock().await;
        config.validate()?;
        let generation = app.core.generation().await;
        let store = app.core.store();
        let mut state = State::load(store)?;
        let kind = config.kind;
        let plan = Plan::resolve(app, config, generation).await?;
        let epoch = state.epoch(kind);
        let programs = json!(plan.native);
        let view = json!({"before":state.plan(kind).map(|p|&p.config),"after":plan.config,
            "revision":epoch,"digest":digest(&plan)?,"network":true,"model_requests":true,
            "client_sha256":programs["codex_sha256"],"checker_sha256":programs["lmfpd_sha256"]});
        if let Some(guard) = approved {
            if guard != &view {
                return Err(stale());
            }
            evidence::admit(app, kind, generation, || {
                let lease = authorize(epoch.checked_add(1).ok_or_else(stale)?)?;
                state.update_managed(store, kind, Some(plan), now(), lease)
            })
            .await?;
            return super::status(store);
        }
        Ok(view)
    }

    pub(crate) async fn managed_disarm(
        &self,
        app: &App,
        kind: Kind,
        approved: Option<&Value>,
        check: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        let _gate = self.0.lock().await;
        let store = app.core.store();
        let mut state = State::load(store)?;
        let plan = state.plan(kind).ok_or_else(stale)?;
        let review = json!({"kind":kind,"before":plan.config,"revision":state.epoch(kind),"after":null,
            "digest":digest(plan)?,"model_requests":false});
        if let Some(guard) = approved {
            if guard != &review {
                return Err(stale());
            }
            check()?;
            state.update(store, kind, None, now())?;
            return super::status(store);
        }
        Ok(review)
    }
}
