//! Collection, transport acknowledgement and provider grants are independent.
//! Periodic collection is opt-in. Reconnects may replay telemetry, never actions.
use crate::host::App;
use agentdrome_contracts::{Fault, Invoke, Outcome, Role};
use agentdrome_transport::Request;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{MissedTickBehavior, interval};

use crate::local::Schedule;
use agentdrome_contracts::valid_id;
use std::collections::{BTreeSet, HashMap};
use tokio::{sync::watch, task::JoinHandle};

// The source manifests supply fresh work. The queue owner, independently,
// supplies retries. A plugin disappearing must never erase a delivery target.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Job {
    Collect { usage: bool, quota: bool },
    Deliver(String),
    Resume(String),
    Flush,
}

impl Job {
    async fn run(&self, app: &App, product: &str) -> Outcome<()> {
        match self {
            Self::Collect { usage, quota } => {
                let req = Invoke::new("telemetry.sync", json!({"usage":usage,"quota":quota}))
                    .app(product);
                let reply = app.core.scheduled(&req, "sync").await?;
                if reply["status"] != "ok" {
                    eprintln!("collection {product}: {}", reply["status"]);
                }
                Ok(())
            }
            Self::Resume(lane) => {
                app.local_service(
                    &Invoke::new("telemetry.resume", json!({"lane":lane})).app(product),
                )
                .await?;
                Ok(())
            }
            Self::Deliver(lane) => drain(app, product, lane).await,
            Self::Flush => flush_gateway(app, product).await,
        }
    }
}

type Running = HashMap<(String, Job), JoinHandle<()>>;

fn launch(app: &Arc<App>, running: &mut Running, product: &str, job: Job) {
    if !valid_id(product) {
        return;
    }
    let key = (product.to_owned(), job.clone());
    if running.contains_key(&key) {
        return;
    }
    let app = app.clone();
    let product = product.to_owned();
    running.insert(
        key,
        tokio::spawn(async move {
            if let Err(e) = job.run(&app, &product).await
                && !matches!(e.code.as_str(), "offline" | "unavailable")
            {
                eprintln!("background {product}: {}", e.code);
            }
        }),
    );
}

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

async fn collect(app: Arc<App>, mut config: watch::Receiver<Schedule>) {
    let mut running = Running::new();
    loop {
        let settings = *config.borrow_and_update();
        let mut timer = interval(Duration::from_secs(settings.seconds.max(10)));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed=config.changed()=>{if changed.is_err(){return} break;},
                _=timer.tick(), if settings.usage || settings.quota=>{
                    running.retain(|_,t|!t.is_finished());
                    let (usage,quota)=sources(&app).await;
                    for product in usage.union(&quota) {
                        if config.has_changed().unwrap_or(true) {break;}
                        let usage=settings.usage && usage.contains(product);
                        let quota=settings.quota && quota.contains(product);
                        if usage {launch(&app,&mut running,product, Job::Collect{usage:true,quota:false});}
                        if quota {launch(&app,&mut running,product, Job::Collect{usage:false,quota:true});}
                    }
                }
            }
        }
    }
}

pub(crate) async fn destinations(app: &App) -> Outcome<Value> {
    app.local_service(&Invoke::new("telemetry.destinations", json!({})))
        .await
}

async fn replay(app: Arc<App>) {
    let mut timer = interval(Duration::from_secs(4));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut running = Running::new();
    loop {
        timer.tick().await;
        running.retain(|_, task| !task.is_finished());
        let Ok(items) = destinations(&app).await else {
            continue;
        };
        for item in items["targets"].as_array().into_iter().flatten() {
            let (Some(product), Some(lane)) = (item["app"].as_str(), item["lane"].as_str()) else {
                continue;
            };
            let job = match item["kind"].as_str() {
                Some("gateway") if app.core.node.role == Role::Hub => Job::Flush,
                Some("staged") => Job::Resume(lane.to_string()),
                Some("outbox") if app.core.node.role == Role::Node => {
                    Job::Deliver(lane.to_string())
                }
                _ => continue,
            };
            launch(&app, &mut running, product, job);
        }
    }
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
    tokio::spawn(collect(app.clone(), schedule));
    tokio::spawn(replay(app.clone()));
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
        let v2 = pending["data_version"] == 2;
        let blocked = |code: &str| {
            let report = Invoke::new(
                "telemetry.blocked",
                json!({"lane":lane,"id":id,"digest":pending["digest"],"code":code}),
            )
            .app(product);
            async move { app.local_service(&report).await }
        };
        if v2 {
            match app
                .network
                .call(
                    hub,
                    Request::new("ingest.supported", json!({"app":product})),
                    None,
                )
                .await
            {
                Ok(info) if info["v2"] == true => {}
                Err(f) if f.code != "forbidden" && f.code != "unavailable" => return Err(f),
                _ => {
                    blocked("upgrade_hub").await?;
                    break;
                }
            }
        }
        let request = if v2 {
            Request::new(
                "ingest.v2",
                json!({"app":product,"lane":lane,"input":pending["batch"],"id":id,"digest":pending["digest"]}),
            )
        } else {
            Request::new("ingest", json!({"app":product,"input":pending["batch"]}))
        };
        let ack = match app.network.call(hub, request, None).await {
            Err(e) if e.code == "upgrade_hub" => {
                blocked("upgrade_hub").await?;
                break;
            }
            reply => reply?,
        };
        let accepted = ["inserted", "duplicates", "updated"]
            .iter()
            .try_fold(0u64, |sum, k| sum.checked_add(ack[*k].as_u64()?));
        if accepted != Some(expected)
            || ack["conflicts"] != 0
            || (v2
                && (ack["data_version"] != 2
                    || ack["id"] != id
                    || ack["digest"] != pending["digest"]))
        {
            blocked(if ack["conflicts"].as_u64().is_some_and(|n| n > 0) {
                "hub_conflict"
            } else {
                "unconfirmed"
            })
            .await?;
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
