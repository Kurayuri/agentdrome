use super::*;
use agentdrome_contracts::Fault;
use std::collections::HashMap;
use tokio::task::JoinHandle;

const MAX_REPLAYS: usize = 4;
type Key = (String, Job);

// The source manifests supply fresh work. The queue owner, independently,
// supplies retries. A plugin disappearing must never erase a delivery target.
#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Job {
    Deliver(String),
    Resume(String),
    Flush,
}

impl Job {
    async fn run(&self, app: &App, product: &str) -> Outcome<()> {
        match self {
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

// Keep only freshly discovered targets. A persistent failure at the front
// of the queue must not crowd out later lanes or start one task per account.
fn round(items: &Value, role: Role, connected: bool, after: Option<&Key>) -> Vec<Key> {
    let mut pending = BTreeSet::new();
    for item in items["targets"].as_array().into_iter().flatten() {
        let (Some(app), Some(lane)) = (item["app"].as_str(), item["lane"].as_str()) else {
            continue;
        };
        if !valid_id(app) || lane.is_empty() || lane.len() > 256 {
            continue;
        }
        let job = match item["kind"].as_str() {
            Some("gateway") if role == Role::Hub => Job::Flush,
            Some("local_gateway") => Job::Flush,
            Some("staged") => Job::Resume(lane.into()),
            Some("outbox") if role == Role::Node && connected => Job::Deliver(lane.into()),
            _ => continue,
        };
        pending.insert((app.to_owned(), job));
    }
    let mut ordered = pending.into_iter().collect::<Vec<_>>();
    if let Some(key) = after {
        let split = ordered.partition_point(|candidate| candidate <= key);
        ordered.rotate_left(split);
    }
    ordered
}

pub(super) async fn run(app: Arc<App>) {
    let mut timer = interval(Duration::from_secs(4));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut running = Running::new();
    let mut cursor = None;
    loop {
        timer.tick().await;
        running.retain(|_, task| !task.is_finished());
        if running.len() >= MAX_REPLAYS {
            continue;
        }
        let Ok(items) = destinations(&app).await else {
            continue;
        };
        let connected = app.network.hub_session().is_some();
        for key in round(&items, app.core.node.role, connected, cursor.as_ref()) {
            if running.len() >= MAX_REPLAYS {
                break;
            }
            if !running.contains_key(&key) {
                launch(&app, &mut running, &key.0, key.1.clone());
                cursor = Some(key);
            }
        }
    }
}

async fn flush_gateway(app: &App, product: &str) -> Outcome<()> {
    let health = Invoke::new("telemetry.health", json!({})).app(product);
    let data = app.local_service(&health).await?;
    let Some(pending) = data["gateway_pending_by_node"].as_object() else {
        return Ok(());
    };
    for node in app.network.nodes() {
        let allowed = node.id == app.core.node.id
            || (app.core.node.role == Role::Hub && node.role == Role::Node);
        if !allowed || !pending.contains_key(&node.id) {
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
    // Capture the UUID, certificate destination and session together. Every
    // queue operation verifies its own destination; every send is limited
    // to this exact live connection, including the protocol probe.
    let Some(hub) = app.network.hub_session() else {
        return Ok(());
    };
    let destination = &hub.destination;
    for _ in 0..16 {
        let pending = app
            .core
            .service_for_hub(
                &Invoke::new("telemetry.pending", json!({"lane":lane})).app(product),
                destination,
            )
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
            async move { app.core.service_for_hub(&report, destination).await }
        };
        if v2 {
            match app
                .network
                .call_session(
                    &hub.id,
                    &hub.session_id,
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
        let ack = match app
            .network
            .call_session(&hub.id, &hub.session_id, request, None)
            .await
        {
            Err(e) if e.code == "upgrade_hub" => {
                blocked("upgrade_hub").await?;
                break;
            }
            reply => reply?,
        };
        if !acknowledged(&pending, &ack, expected) {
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
        app.core
            .service_for_hub(
                &Invoke::new(
                    "telemetry.ack",
                    json!({"lane":lane,"id":id,"digest":pending["digest"]}),
                )
                .app(product),
                destination,
            )
            .await?;
    }
    Ok(())
}

fn acknowledged(pending: &Value, ack: &Value, expected: u64) -> bool {
    let accepted = ["inserted", "duplicates", "updated"]
        .iter()
        .try_fold(0u64, |sum, k| sum.checked_add(ack[*k].as_u64()?));
    accepted == Some(expected)
        && ack["conflicts"] == 0
        && ack
            .get("conflict_indices")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        && (pending["data_version"] != 2
            || (ack["data_version"] == 2
                && ack["id"] == pending["id"]
                && ack["digest"] == pending["digest"]))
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
    fn contradictory_or_incomplete_receipts_never_release_batches() {
        let mut pending = json!({"id":7,"digest":"abc"});
        let mut ack = json!({"inserted":1,"duplicates":0,"updated":0,"conflicts":0});
        assert!(acknowledged(&pending, &ack, 1));
        pending["data_version"] = json!(2);
        assert!(!acknowledged(&pending, &ack, 1));
        for field in ["data_version", "id", "digest"] {
            ack[field] = pending[field].clone();
        }
        ack["conflict_indices"] = json!([]);
        assert!(acknowledged(&pending, &ack, 1));
        assert!(!acknowledged(&pending, &ack, 2));
        for invalid in [Value::Null, json!([0]), json!("")] {
            ack["conflict_indices"] = invalid;
            assert!(!acknowledged(&pending, &ack, 1));
        }
    }

    #[test]
    fn replays_rotate_across_failing_lanes_and_drop_stale_targets() {
        let mut targets: Vec<_> = (0..17)
            .map(|id| {
                json!({
                    "app":"codex", "kind":"outbox", "lane":format!("quota:{id}")
                })
            })
            .collect();
        targets.push(targets[0].clone());
        targets.push(json!({"app":"codex","kind":"gateway","lane":"usage"}));
        let items = json!({"targets":targets});
        let mut last = None;
        let mut visited = BTreeSet::new();
        for _ in 0..5 {
            let batch = round(&items, Role::Node, true, last.as_ref());
            assert_eq!(batch.len(), 17);
            for key in batch.into_iter().take(MAX_REPLAYS) {
                visited.insert(key.clone());
                last = Some(key);
            }
        }
        assert_eq!(visited.len(), 17);
        assert!(round(&items, Role::Node, false, last.as_ref()).is_empty());
        assert_eq!(
            round(&items, Role::Hub, false, None),
            vec![("codex".into(), Job::Flush)]
        );
        let single = json!({"targets":[{"app":"codex","kind":"staged","lane":"usage"}]});
        assert_eq!(
            round(&single, Role::Node, false, last.as_ref()),
            vec![("codex".into(), Job::Resume("usage".into()))]
        );
    }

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
