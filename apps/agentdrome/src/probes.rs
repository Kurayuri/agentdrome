//! Local-only probes. Reading quota history and classifying a report never
//! authorize generating one. The web console receives a redacted projection.
mod evidence;
mod run;
mod state;
pub(crate) mod web;
use crate::host::{App, invalid};
use agentdrome_contracts::{Fault, Invoke, Outcome, now};
use agentdrome_core::{Core, Store};
use agentdrome_platform::probe::Native;
use clap::{Args, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use state::{Plan, State};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::Mutex,
    time::{MissedTickBehavior, interval},
};

fn unavailable(reason: &'static str) -> Fault {
    Fault::new("unavailable", reason)
}

#[derive(Default)]
pub struct Jobs(Arc<Mutex<()>>);

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, Eq, PartialEq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Kicker,
    Lmfpd,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Kicker, Self::Lmfpd];
    fn lease(self) -> &'static str {
        match self {
            Self::Kicker => "management.schedule.v1.kicker",
            Self::Lmfpd => "management.schedule.v1.lmfpd",
        }
    }
    fn plugin(self) -> &'static str {
        match self {
            Self::Kicker => "kicker",
            Self::Lmfpd => "lmfpd",
        }
    }
    fn action(self) -> Invoke {
        Invoke::new(
            match self {
                Self::Kicker => "kicker.check",
                Self::Lmfpd => "lmfpd.inspect",
            },
            json!({}),
        )
        .app("codex")
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Window {
    key: String,
    reset_at: i64,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[group(skip)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    #[arg(value_enum)]
    kind: Kind,
    /// Explicit Codex model. Changing it always requires a new preview
    #[arg(long)]
    model: String,
    /// Minimum seconds between checks (60 to 86400)
    #[arg(long)]
    every: u32,
    /// Maximum paid probe launches in a UTC day
    #[arg(long)]
    max_runs: u32,
    /// Agreed upper cost per run in millionths of a US dollar
    #[arg(long)]
    cost_microusd: u64,
    /// Daily local reservation cap for this task in millionths of a US dollar
    #[arg(long)]
    daily_microusd: u64,
}

impl Arm {
    fn validate(&self) -> Outcome<()> {
        if !Native::valid_model(&self.model)
            || !(60..=86400).contains(&self.every)
            || !(1..=1440).contains(&self.max_runs)
            || self.cost_microusd == 0
            || self.cost_microusd > self.daily_microusd
            || self.daily_microusd > 1_000_000_000_000
        {
            return Err(Fault::new(
                "invalid_request",
                "请核对模型、间隔 60 到 86400 秒、每日启动 1 到 1440 次和非零单次预留及每日预算。",
            ));
        }
        Ok(())
    }
}

#[derive(Subcommand, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Local schedules, reservations and recent outcomes
    Status,
    /// Read the last verified native subscription sample without refreshing it
    Window,
    /// Preview a schedule for this verified pool, or enable it with explicit consent
    Arm {
        #[command(flatten)]
        config: Arm,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        allow_model_requests: bool,
        #[arg(long)]
        apply: bool,
    },
    /// Stop future runs without erasing reservations and window receipts
    Disarm {
        #[arg(value_enum)]
        kind: Kind,
        #[arg(long)]
        apply: bool,
    },
    /// Check eligibility now. --apply may use an already armed allowance
    Run {
        #[arg(value_enum)]
        kind: Kind,
        #[arg(long)]
        apply: bool,
    },
}

pub fn status(store: &Store) -> Outcome<Value> {
    Ok(State::load(store)?.view(now()))
}

fn reply(apply: bool, result: Value) -> Value {
    json!({"status":if apply {"ok"} else {"preview"},"result":result})
}

impl Jobs {
    pub fn open(store: &Store) -> Self {
        if State::recover(store).is_err() {
            // Every probe operation must still load and validate the same
            // store. A bad record should not block unrelated host services.
            eprintln!("Local probe state unavailable, no new probes scheduled.");
        }
        Self(Arc::new(Mutex::new(())))
    }

    pub async fn handle(&self, app: &App, data: Value) -> Outcome<Value> {
        let command: Command = serde_json::from_value(data).map_err(|_| invalid())?;
        let store = app.core.store();
        if let Command::Run { kind, apply } = command {
            return self.tick(app, kind, apply, false).await;
        }
        let _gate = self.0.lock().await;
        let mut state = State::load(store)?;
        match command {
            Command::Status => Ok(reply(true, state.view(now()))),
            Command::Window => {
                let generation = app.core.generation().await;
                let target = evidence::current(app, Kind::Kicker, generation).await?;
                let decision =
                    evidence::check(app, &target, state.windows(&target.pool), generation).await?;
                Ok(reply(true, json!(decision)))
            }
            Command::Arm {
                config,
                expect,
                apply,
                allow_model_requests,
            } => {
                config.validate()?;
                let kind = config.kind;
                let generation = app.core.generation().await;
                let proposed = Plan::resolve(app, config, generation).await?;
                let approved = proposed.native.clone();
                let programs = tokio::task::spawn_blocking(move || approved.local_programs())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| unavailable("program_changed"))?;
                let review = json!({"programs":programs,"plan":proposed,"epoch":state.epoch(kind),"node":app.core.node.id,
                    "previous":state.plan(kind),"network":true,"model_requests":true,
                    "reservation":"本机按自报单次上限预扣，不代表上游账单或提供方的强制费用上限。失败和中断不退回。",
                    "scope":"本机默认 Codex 订阅。只在常驻服务运行时自动检查，授权持续到本机撤销。"});
                let sha = format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(&review).map_err(|_| invalid())?)
                );
                if apply {
                    if !allow_model_requests || expect.as_deref() != Some(&sha) {
                        return Err(Fault::new(
                            "conflict",
                            "请重新核对本机身份、程序、频率和预算，用 --expect 指定计划摘要并显式给出 --allow-model-requests。",
                        ));
                    }
                    evidence::admit(app, kind, generation, || {
                        state.update(store, kind, Some(proposed), now())
                    })
                    .await?;
                }
                Ok(reply(apply, json!({"review":review,"plan_sha256":sha})))
            }
            Command::Disarm { kind, apply } => {
                let result = json!({"kind":kind,"enabled":false,"stops_in_flight":false,"clears_history":false});
                if apply && state.plan(kind).is_some() {
                    state.update(store, kind, None, now())?;
                }
                Ok(reply(apply, result))
            }
            Command::Run { .. } => unreachable!(),
        }
    }
}

pub async fn schedule(app: Arc<App>) {
    let mut timer = interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        for kind in Kind::ALL {
            if let Err(error) = app.probes.tick(&app, kind, true, true).await {
                eprintln!("Local probe paused: {}", error.code);
            }
        }
    }
}
