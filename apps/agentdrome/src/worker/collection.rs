//! One owner admits both timer and configuration/discovery events. No pending
//! request is carried across a settings change, a removal or a process restart.
use super::history::{Attempt, History, Lane, PARALLEL, Status, Trigger};
use super::{App, Schedule, sources};
use agentdrome_contracts::{Invoke, Outcome, now, valid_id};
use futures_util::FutureExt;
use serde_json::json;
use std::{panic::AssertUnwindSafe, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{MissedTickBehavior, interval},
};

type Completion = (Attempt, Status, Option<&'static str>);

async fn run(
    app: &App,
    row: &Attempt,
    generation: u64,
    policy: &watch::Receiver<Schedule>,
) -> (Status, Option<&'static str>) {
    let lane = row.lane.name();
    let req = Invoke::new(
        "telemetry.sync",
        json!({
            "usage":row.lane==Lane::Usage,"quota":row.lane==Lane::Quota,
        }),
    )
    .app(&row.app);
    let reply = match app
        .core
        .scheduled_checked(&req, "sync", |current| {
            #[cfg(target_os = "linux")]
            if !crate::local::collection_approved(app.core.store()) {
                return false;
            }
            current == generation && !policy.has_changed().unwrap_or(true)
        })
        .await
    {
        Ok(value) => value,
        Err(e) => {
            return match e.code.as_str() {
                "schedule_cancelled" => (Status::Cancelled, None),
                "plugin_timeout" | "outcome_unknown" | "plugin_protocol" => {
                    (Status::Unknown, Some("interrupted"))
                }
                "unavailable" | "ambiguous" => (Status::Failed, Some("unavailable")),
                _ => (Status::Failed, Some("collection_failed")),
            };
        }
    };
    match (reply["status"].as_str(), reply[lane]["status"].as_str()) {
        (Some("ok"), Some("ok")) => (Status::Ok, None),
        (Some("partial"), _) | (_, Some("partial")) => (Status::Partial, Some("partial")),
        _ => (
            Status::Failed,
            Some(if row.lane == Lane::Quota {
                "quota_unavailable"
            } else {
                "usage_failed"
            }),
        ),
    }
}

async fn dispatch(
    app: Arc<App>,
    row: Attempt,
    generation: u64,
    policy: watch::Receiver<Schedule>,
) -> Completion {
    let (status, error) = AssertUnwindSafe(run(&app, &row, generation, &policy))
        .catch_unwind()
        .await
        .unwrap_or((Status::Unknown, Some("interrupted")));
    (row, status, error)
}

pub(super) async fn collect(app: Arc<App>, mut policy: watch::Receiver<Schedule>) -> Outcome<()> {
    let store = app.core.store();
    let mut journal = History::load(store)?;
    let mut running = JoinSet::<Completion>::new();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut settings = *policy.borrow_and_update();
    let mut first = true;
    let mut last_generation = None;
    let mut candidates = Vec::new();
    let mut cursor = 0;
    loop {
        let mut trigger = tokio::select! {
            changed = policy.changed() => {
                if changed.is_err() {return Ok(())}
                settings = *policy.borrow_and_update();
                Trigger::Settings
            },
            _ = tick.tick(), if settings.usage || settings.quota => {
                if first {Trigger::Start} else {Trigger::Timer}
            },
            Some(result) = running.join_next(), if !running.is_empty() => {
                let (row,status,error) = result.map_err(|_| agentdrome_contracts::Fault::new("interrupted","Scheduled task interrupted"))?;
                journal.finish(store,row,status,error)?;
                Trigger::Timer
            }
        };
        first = false;
        if !settings.usage && !settings.quota {
            continue;
        }
        let generation = app.core.generation().await;
        if last_generation != Some(generation) || trigger == Trigger::Settings {
            if last_generation.is_some() && trigger == Trigger::Timer {
                trigger = Trigger::Source;
            }
            let (usage, quota) = sources(&app).await;
            candidates.clear();
            for product in usage.union(&quota).filter(|app| valid_id(app)) {
                if settings.usage && usage.contains(product) {
                    candidates.push((product.clone(), Lane::Usage));
                }
                if settings.quota && quota.contains(product) {
                    candidates.push((product.clone(), Lane::Quota));
                }
            }
            cursor = 0;
            last_generation = Some(generation);
        }
        for _ in 0..candidates.len() {
            if running.len() >= PARALLEL || policy.has_changed().unwrap_or(true) {
                break;
            }
            let (product, lane) = &candidates[cursor];
            cursor = (cursor + 1) % candidates.len();
            if journal.due(product, *lane, settings, now()) {
                let row = journal.start(store, product, *lane, trigger)?;
                running.spawn(dispatch(app.clone(), row, generation, policy.clone()));
            }
        }
    }
}
