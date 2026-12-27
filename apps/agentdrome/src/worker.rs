//! Collection, transport acknowledgement and provider grants are independent.
//! Periodic collection is opt-in. Reconnects may replay telemetry, never actions.
mod collection;
mod history;
mod replay;
use crate::host::App;
use agentdrome_contracts::{Invoke, Outcome, Role};
use agentdrome_transport::Request;
pub(crate) use history::{history, recover_jobs};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{MissedTickBehavior, interval};

use crate::local::Schedule;
use agentdrome_contracts::valid_id;
use std::collections::BTreeSet;
use tokio::sync::watch;

pub(crate) async fn sources(app: &App) -> (BTreeSet<String>, BTreeSet<String>) {
    tokio::join!(
        app.core.applications("usage.collect"),
        app.core.applications("quota.collect")
    )
}

pub(crate) async fn advertise(app: &App, snapshot: &mut agentdrome_contracts::Snapshot) {
    let (mut products, quota) = sources(app).await;
    products.extend(quota);
    products.extend(app.core.applications("quota.targets").await);
    if let Ok(value) = destinations(app).await {
        products.extend(
            value["apps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|a| valid_id(a))
                .map(str::to_owned),
        );
    }
    for plugin in &mut snapshot.plugins {
        if plugin.manifest.apps.is_empty() && plugin.manifest.find("telemetry.sync").is_some() {
            plugin.manifest.apps = products.iter().cloned().collect();
        }
    }
}

pub(crate) async fn destinations(app: &App) -> Outcome<Value> {
    app.local_service(&Invoke::new("telemetry.destinations", json!({})))
        .await
}

pub fn start(app: Arc<App>, port: u16, schedule: watch::Receiver<Schedule>) {
    let core = app.core.clone();
    tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(10));
        loop {
            timer.tick().await;
            core.expire_previews().await;
        }
    });
    let scheduler = app.clone();
    tokio::spawn(async move {
        if let Err(error) = collection::collect(scheduler, schedule).await {
            eprintln!("Collection scheduler stopped: {}", error.code);
        }
    });
    tokio::spawn(replay::run(app.clone()));
    #[cfg(target_os = "linux")]
    tokio::spawn(crate::probes::schedule(app.clone()));
    if app.core.node.role == Role::Node {
        refresh_catalog(app, port);
    }
}

fn refresh_catalog(app: Arc<App>, port: u16) {
    tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut previous = None;
        loop {
            timer.tick().await;
            let Some(hub) = app.network.hub_session() else {
                continue;
            };
            let session = hub.session_id;
            let res = app
                .network
                .call_session(
                    &hub.id,
                    &session,
                    Request::new("offers", json!({"input":{}})),
                    None,
                )
                .await;
            if let Ok(catalog) = res
                && app.network.session_id(&hub.id).as_ref() == Some(&session)
            {
                // Do not queue an unchanged directory behind an unrelated
                // slow write. A plugin rebind or reconnect forces a full sync.
                let generation = app.core.generation().await;
                if previous
                    .as_ref()
                    .is_some_and(|(gen_id, old)| *gen_id == generation && old == &catalog)
                    && app.relay.renew(&session)
                {
                    continue;
                }
                let input = json!({"providers":catalog["providers"],"port":port});
                let req = Invoke::new("provider.receive", input);
                match app.core.service_for_hub(&req, &hub.destination).await {
                    Ok(data) => {
                        if let Ok(revisions) = serde_json::from_value(data["revisions"].clone())
                            && app.network.session_id(&hub.id).as_ref() == Some(&session)
                        {
                            app.relay.refresh(session, revisions);
                            previous = Some((generation, catalog));
                        }
                    }
                    Err(e) => eprintln!("catalog: {}", e.code),
                }
            }
        }
    });
}
