//! Collection, transport acknowledgement and provider grants are independent.
//! Periodic collection is opt-in. Reconnects may replay telemetry, never actions.
use crate::host::App;
use agentdrome_contracts::{Fault, Invoke, Outcome, Role};
use agentdrome_transport::Request;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{MissedTickBehavior, interval};

// Discover scheduled targets again on every tick. Rebinding a plugin does
// not require a restart and an uninstalled adapter stops receiving new jobs.
#[derive(Clone, Copy)]
enum Job {
    Collect(bool),
    Deliver(&'static str),
    Flush,
}

impl Job {
    fn capability(self) -> &'static str {
        match self {
            Self::Collect(_) => "telemetry.sync",
            Self::Deliver(_) => "telemetry.pending",
            Self::Flush => "telemetry.flush",
        }
    }
    async fn run(self, app: &App, product: &str) -> Outcome<()> {
        match self {
            Self::Collect(quota) => {
                let req = Invoke::new("telemetry.sync", json!({"quota":quota})).app(product);
                let reply = app.local_service(&req).await?;
                if reply["status"] != "ok" {
                    eprintln!("collection {product}: {}", reply["status"]);
                }
                Ok(())
            }
            Self::Deliver(lane) => drain(app, product, lane).await,
            Self::Flush => flush_gateway(app, product).await,
        }
    }
}

fn schedule(app: Arc<App>, job: Job, seconds: u64) {
    tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(seconds));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut running = std::collections::HashMap::<String, tokio::task::JoinHandle<()>>::new();
        loop {
            timer.tick().await;
            running.retain(|_, handle| !handle.is_finished());
            for product in app.core.applications(job.capability()).await {
                if running.contains_key(&product) {
                    continue;
                }
                let app = app.clone();
                running.insert(
                    product.clone(),
                    tokio::spawn(async move {
                        if let Err(e) = job.run(&app, &product).await
                            && !matches!(e.code.as_str(), "offline" | "unavailable")
                        {
                            eprintln!("{} {product}: {}", job.capability(), e.code);
                        }
                    }),
                );
            }
        }
    });
}

pub fn start(app: Arc<App>, port: u16) {
    let core = app.core.clone();
    tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(10));
        loop {
            timer.tick().await;
            core.expire_previews().await;
        }
    });
    if let Some(seconds) = std::env::var("AGENTDROME_SYNC_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s > 0)
    {
        let quota = std::env::var("AGENTDROME_SYNC_QUOTA").is_ok_and(|v| v == "1");
        schedule(app.clone(), Job::Collect(quota), seconds.max(10));
    }
    if app.core.node.role == Role::Hub {
        schedule(app, Job::Flush, 10);
        return;
    }
    if app.core.node.role != Role::Node {
        return;
    }
    for lane in ["usage", "quota"] {
        schedule(app.clone(), Job::Deliver(lane), 4);
    }
    refresh_catalog(app, port);
}

fn refresh_catalog(app: Arc<App>, port: u16) {
    tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut previous = None;
        loop {
            timer.tick().await;
            let Some(hub) = app.network.hub() else { return };
            let Some(session) = app.network.session_id(hub) else {
                continue;
            };
            let res = app
                .network
                .call(hub, Request::new("offers", json!({"input":{}})), None)
                .await;
            if let Ok(catalog) = res
                && app.network.session_id(hub).as_ref() == Some(&session)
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
                match app.local_service(&req).await {
                    Ok(data) => {
                        if let Ok(revisions) = serde_json::from_value(data["revisions"].clone())
                            && app.network.session_id(hub).as_ref() == Some(&session)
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

async fn flush_gateway(app: &App, product: &str) -> Outcome<()> {
    let health = Invoke::new("telemetry.health", json!({})).app(product);
    let data = app.local_service(&health).await?;
    let Some(pending) = data["gateway_pending_by_node"].as_object() else {
        return Ok(());
    };
    for node in app.network.nodes() {
        if node.role != Role::Node || !pending.contains_key(&node.id) {
            continue;
        }
        let flush = Invoke::new("telemetry.flush", json!({})).app(product);
        if let Err(error) = app.core.service(&flush, &node.id, None).await {
            eprintln!("gateway replay {product}: {}", error.code);
        }
    }
    Ok(())
}

async fn drain(app: &App, product: &str, lane: &str) -> Outcome<()> {
    let Some(hub) = app.network.hub() else {
        return Ok(());
    };
    if !app.network.nodes().iter().any(|n| n.id == hub && n.online) {
        return Ok(());
    }
    for _ in 0..16 {
        let pending = app
            .local_service(&Invoke::new("telemetry.pending", json!({"lane":lane})).app(product))
            .await?;
        if pending.get("id") == Some(&Value::Null) {
            break;
        }
        let (id, expected) = batch(&pending, lane)?;
        let request = Request::new("ingest", json!({"app":product,"input":pending["batch"]}));
        let ack = app.network.call(hub, request, None).await?;
        let accepted = ["inserted", "duplicates", "updated"]
            .iter()
            .try_fold(0u64, |sum, k| sum.checked_add(ack[*k].as_u64()?));
        if accepted != Some(expected) || ack["conflicts"] != 0 {
            return Err(Fault::new(
                "unconfirmed",
                "Batch not acknowledged by the hub",
            ));
        }
        app.local_service(
            &Invoke::new(
                "telemetry.ack",
                json!({"lane":lane,"id":id,"digest":pending["digest"]}),
            )
            .app(product),
        )
        .await?;
    }
    Ok(())
}

fn batch(pending: &Value, lane: &str) -> Outcome<(i64, u64)> {
    let invalid = || Fault::new("plugin_protocol", "Invalid outbox batch");
    let id = pending["id"]
        .as_i64()
        .filter(|n| *n > 0)
        .ok_or_else(invalid)?;
    let data = pending["batch"].as_object().ok_or_else(invalid)?;
    let key = if lane == "usage" {
        "records"
    } else {
        "observations"
    };
    let count = data
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(invalid)?
        .len();
    if count == 0
        || data.len() != 1
        || !pending["digest"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(invalid());
    }
    Ok((id, count as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_single_lane_batches_are_sent() {
        let mut entry = json!({"id":1,"batch":{"records":[{}]}});
        assert!(batch(&entry, "usage").is_err());
        entry["digest"] = json!("0".repeat(64));
        assert_eq!(batch(&entry, "usage").unwrap(), (1, 1));
        assert!(batch(&entry, "quota").is_err());
        entry["batch"]["observations"] = json!([]);
        assert!(batch(&entry, "usage").is_err());
    }
}
