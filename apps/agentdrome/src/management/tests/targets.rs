use super::*;

// Exercise the actual target handler and mTLS channel with synthetic hub
// assertions. Browser tests cover the independent WebAuthn issuance path.
struct Pair {
    hub: Arc<App>,
    leaf: Arc<App>,
    actor: Actor,
    _temp: TempDir,
}

async fn until(ready: impl Fn() -> bool) -> Result<()> {
    timeout(Duration::from_secs(8), async {
        while !ready() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

impl Pair {
    async fn connect() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let hub = host(&temp, "hub", Role::Hub).await?;
        let leaf = host(&temp, "leaf", Role::Node).await?;
        hub.network.replace_peers(vec![Peer {
            identity: leaf.public.clone(),
            endpoint: None,
        }])?;
        let addr = hub
            .network
            .start(Some("127.0.0.1:0".parse()?), hub.clone())
            .await?
            .unwrap();
        leaf.network.replace_peers(vec![Peer {
            identity: hub.public.clone(),
            endpoint: Some(format!("wss://{addr}")),
        }])?;
        leaf.network.start(None, leaf.clone()).await?;
        let actor = actor(&hub.core.node.id);
        let pair = Self {
            hub,
            leaf,
            actor,
            _temp: temp,
        };
        pair.wait_connected().await?;
        Ok(pair)
    }

    async fn wait_connected(&self) -> Result<()> {
        until(|| {
            self.hub
                .network
                .session_id(&self.leaf.core.node.id)
                .is_some()
                && self.leaf.network.hub_session().is_some()
        })
        .await
    }

    fn delegate(&self, scopes: &[&str]) -> Result<()> {
        let new = Delegation::load(&self.leaf)?.replace(
            self.leaf.network.hub_identity(),
            scopes.iter().map(|s| (*s).to_owned()).collect(),
        )?;
        self.leaf.core.store().set(authority::KEY, &new)
    }

    async fn send(&self, actor: &Actor, node: &str, command: Value) -> Outcome<Value> {
        let session = self
            .hub
            .network
            .session_id(&self.leaf.core.node.id)
            .ok_or_else(|| Fault::new("offline", "disconnected"))?;
        self.hub
            .network
            .call_session(
                &self.leaf.core.node.id,
                &session,
                Rpc::new(
                    METHOD,
                    json!({"actor":actor, "request":request(node,command)}),
                ),
                None,
            )
            .await
    }

    async fn rpc(&self, command: Value) -> Outcome<Value> {
        self.send(&self.actor, &self.leaf.core.node.id, command)
            .await
    }

    async fn status(&self) -> Outcome<Value> {
        let reply = self
            .rpc(json!({"type":"query", "action":"collection.status", "input":{}}))
            .await?;
        Ok(reply["result"]["settings"].clone())
    }
}

fn pause(revision: u64) -> Value {
    json!({"type":"preview", "action":"collection.pause","input":{"revision":revision}})
}
fn confirm(preview: &Value) -> Value {
    json!({"type":"confirm","id":preview["operation"]["id"],"ticket":preview["ticket"]})
}
fn get(preview: &Value) -> Value {
    json!({"type":"get","id":preview["operation"]["id"]})
}

#[tokio::test]
async fn resolution_requires_current_global_inventory_access_on_the_exact_target() -> Result<()> {
    let pair = Pair::connect().await?;
    let query = json!({"type":"query","action":"plugins.resolve","input":{
        "capability":"example.read","app":"","version":1
    }});
    assert_eq!(error(pair.rpc(query.clone()).await), "forbidden");
    pair.delegate(&["collection.read"])?;
    assert_eq!(error(pair.rpc(query.clone()).await), "forbidden");
    assert!(pair.delegate(&["plugins.read:demo:default"]).is_err());
    pair.delegate(&["plugins.read"])?;
    let value = pair.rpc(query.clone()).await?;
    assert_eq!(value["result"]["node"], pair.leaf.core.node.id);
    assert_eq!(value["result"]["instance"], "default");
    assert_eq!(value["result"]["edges"], json!([]));
    assert_eq!(value["result"]["omitted_edges"], 0);
    assert_eq!(
        error(
            pair.send(&pair.actor, &pair.hub.core.node.id, query.clone())
                .await
        ),
        "forbidden"
    );
    for (field, invalid) in [
        ("node", json!(pair.hub.core.node.id)),
        ("version", json!(0)),
        ("instance", json!("../other")),
        ("input", json!({"call":true})),
    ] {
        let mut forged = query.clone();
        forged["input"][field] = invalid;
        assert_eq!(error(pair.rpc(forged).await), "invalid_request");
    }
    pair.delegate(&[])?;
    assert_eq!(error(pair.rpc(query).await), "forbidden");
    Ok(())
}

#[tokio::test]
async fn pairing_is_not_delegation_and_collection_cannot_expand_authority() -> Result<()> {
    let pair = Pair::connect().await?;
    let discover = json!({"type":"discover"});
    assert_eq!(error(pair.rpc(discover.clone()).await), "forbidden");
    pair.delegate(&["collection.read"])?;
    let info = pair.rpc(discover.clone()).await?;
    assert_eq!(info["node"], pair.leaf.core.node.id);
    assert_eq!(info["version"], VERSION);
    assert!(info["observed_at"].as_i64().unwrap() > 0);
    let actions = info["actions"].as_array().unwrap();
    assert!(!actions.iter().any(|v| v["local_only"] == true));
    assert!(
        actions
            .iter()
            .any(|v| v["id"] == "collection.status" && v["allowed"] == true)
    );
    assert!(
        actions
            .iter()
            .any(|v| v["id"] == "collection.pause" && v["allowed"] == false)
    );
    let original = pair.status().await?;
    assert_eq!(original["revision"], 0);
    assert_eq!(error(pair.rpc(pause(0)).await), "forbidden");
    assert_eq!(
        error(
            pair.rpc(json!({"type":"query","action":"delegation.view","input":{}}))
                .await
        ),
        "forbidden"
    );
    let self_grant = json!({
        "type":"preview","action":"delegation.set",
        "input":{"scopes":["collection.write"],"revision":1}
    });
    assert_eq!(error(pair.rpc(self_grant).await), "forbidden");
    let mut forged = pair.actor.clone();
    forged.owner.issuer = pair.leaf.core.node.id.clone();
    assert_eq!(
        error(pair.send(&forged, &pair.leaf.core.node.id, discover).await),
        "forbidden"
    );
    pair.delegate(&["collection.read", "collection.write"])?;
    let mut schedule = json!({"type":"preview","action":"collection.schedule","input":{
        "revision":0,"schedule":{"usage":false,"quota":true,"seconds":60}
    }});
    assert_eq!(error(pair.rpc(schedule.clone()).await), "forbidden");
    schedule["action"] = json!("collection.quota");
    assert_eq!(error(pair.rpc(schedule.clone()).await), "forbidden");
    pair.delegate(&["collection.read", "collection.quota"])?;
    let info = pair.rpc(json!({"type":"discover"})).await?;
    let quota_actions: Vec<_> = info["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|action| action["permission"] == "collection.quota")
        .collect();
    assert!(quota_actions.len() >= 2);
    assert!(
        quota_actions
            .iter()
            .all(|action| action["allowed"] == false)
    );
    assert_eq!(error(pair.rpc(schedule.clone()).await), "forbidden");
    let resume =
        json!({"type":"preview","action":"collection.resume_quota","input":{"revision":0}});
    assert_eq!(error(pair.rpc(resume).await), "forbidden");
    pair.delegate(&["collection.read", "collection.write", "collection.quota"])?;
    let preview = pair.rpc(schedule).await?;
    assert_eq!(
        error(pair.rpc(confirm(&preview)).await),
        "reauthentication_required"
    );
    assert_eq!(pair.status().await?, original);
    let mut verified = pair.actor.clone();
    verified.verified_until = now() + 60;
    let reply = pair
        .send(&verified, &pair.leaf.core.node.id, confirm(&preview))
        .await?;
    assert_eq!(reply["operation"]["state"], "succeeded");
    assert_eq!(reply["result"]["saved"]["quota"], true);
    assert_eq!(pair.status().await?, reply["result"]);
    pair.delegate(&["collection.read", "collection.write"])?;
    let stop = pair.rpc(pause(1)).await?;
    assert_eq!(pair.rpc(confirm(&stop)).await?["result"]["paused"], true);
    assert_eq!(pair.status().await?["requires_quota"], true);
    let resume = json!({"type":"preview","action":"collection.resume","input":{"revision":2}});
    assert_eq!(error(pair.rpc(resume).await), "forbidden");
    // Only settings are changed. The fixture has no background worker.
    assert!(
        pair.hub
            .core
            .store()
            .get::<Value>("collection.schedule.v1")?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_confirmations_apply_once_and_hide_old_results_after_redelegation() -> Result<()>
{
    let pair = Pair::connect().await?;
    let grants = ["collection.read", "collection.write"];
    pair.delegate(&grants)?;
    let preview = pair.rpc(pause(0)).await?;
    let stale = pair.rpc(pause(0)).await?;
    let id = preview["operation"]["id"].as_str().unwrap();
    let mut edited = confirm(&preview);
    edited["ticket"] = stale["ticket"].clone();
    assert_eq!(error(pair.rpc(edited).await), "forbidden");
    assert_eq!(
        error(
            pair.send(&pair.actor, &pair.hub.core.node.id, confirm(&preview))
                .await
        ),
        "forbidden"
    );
    let mut other = actor(&pair.hub.core.node.id);
    assert_eq!(
        error(
            pair.send(&other, &pair.leaf.core.node.id, get(&preview))
                .await
        ),
        "not_found"
    );
    other.owner = pair.actor.owner.clone();
    assert_eq!(
        error(
            pair.send(&other, &pair.leaf.core.node.id, confirm(&preview))
                .await
        ),
        "forbidden"
    );
    let (a, b) = tokio::join!(pair.rpc(confirm(&preview)), pair.rpc(confirm(&preview)));
    let (a, b) = (a?, b?);
    assert_eq!(a["operation"]["state"], "succeeded");
    assert_eq!(a["operation"], b["operation"]);
    assert_eq!(a["result"], b["result"]);
    assert_eq!(pair.status().await?["revision"], 1);
    assert_eq!(pair.status().await?["paused"], true);
    let retry = pair.rpc(confirm(&stale)).await?;
    assert_eq!(retry["operation"]["state"], "failed");
    assert_eq!(retry["operation"]["error"], "conflict");
    assert_eq!(pair.status().await?["revision"], 1);
    let rows = pair.leaf.core.store().audit()?;
    let statuses: Vec<_> = rows
        .iter()
        .rev()
        .filter(|row| row.operation.as_deref() == Some(id))
        .map(|e| e.status.as_str())
        .collect();
    assert_eq!(statuses, ["preview", "started", "ok"]);
    let draft = pair.rpc(pause(1)).await?;
    pair.delegate(&["collection.read"])?;
    assert_eq!(error(pair.rpc(confirm(&draft)).await), "forbidden");
    assert_eq!(error(pair.rpc(get(&preview)).await), "forbidden");
    assert_eq!(
        pair.rpc(json!({"type":"list"})).await?["operations"],
        json!([])
    );
    pair.delegate(&grants)?;
    assert_eq!(error(pair.rpc(confirm(&draft)).await), "conflict");
    let previous = pair.rpc(confirm(&preview)).await?;
    assert_eq!(previous["operation"]["state"], "succeeded");
    assert!(previous.get("result").is_none());
    assert_eq!(pair.status().await?["revision"], 1);
    Ok(())
}

#[tokio::test]
async fn a_disconnected_waiter_cannot_apply_a_preview_on_a_new_link() -> Result<()> {
    let pair = Arc::new(Pair::connect().await?);
    pair.delegate(&["collection.read", "collection.write"])?;
    let preview = pair.rpc(pause(0)).await?;
    let leaf = &pair.leaf;
    let gate = leaf.management.mutation.lock().await;
    let available = leaf.management.permits.available_permits();
    let send = pair.clone();
    let cmd = confirm(&preview);
    let queued = tokio::spawn(async move { send.rpc(cmd).await });
    until(|| leaf.management.permits.available_permits() < available).await?;
    let prior = leaf.network.hub_session().unwrap();
    let peers = leaf.network.peers();
    leaf.network.replace_peers(vec![])?;
    until(|| pair.hub.network.session_id(&leaf.core.node.id).is_none()).await?;
    let lost = timeout(Duration::from_secs(3), queued).await??;
    assert!(matches!(
        error(lost).as_str(),
        "outcome_unknown" | "offline"
    ));
    leaf.network.replace_peers(peers)?;
    pair.wait_connected().await?;
    assert_ne!(
        leaf.network.hub_session().unwrap().session_id,
        prior.session_id
    );
    drop(gate);
    until(|| leaf.management.permits.available_permits() == available).await?;
    assert_eq!(pair.status().await?["revision"], 0);
    assert_eq!(error(pair.rpc(confirm(&preview)).await), "conflict");
    assert_eq!(pair.status().await?["revision"], 0);
    let result = pair.rpc(get(&preview)).await?;
    assert_eq!(result["operation"]["state"], "failed");
    assert!(result.get("ticket").is_none());
    Ok(())
}

#[tokio::test]
async fn cancelling_collection_creates_no_legacy_ticket_or_second_audit_trace() -> Result<()> {
    let pair = Pair::connect().await?;
    pair.delegate(&["collection.read", "collection.write"])?;
    let store = pair.leaf.core.store();
    let old = store.audit()?.len();
    let draft = pair.rpc(pause(0)).await?;
    let id = draft["operation"]["id"].as_str().unwrap();
    let rows = store.audit()?;
    assert_eq!(rows.len(), old + 1);
    assert_eq!(rows[0].operation.as_deref(), Some(id));
    assert_eq!(rows[0].status, "preview");
    assert!(draft["review"].get("guard").is_none());
    let cancel = json!({"type":"cancel","id":id});
    for _ in 0..2 {
        let reply = pair.rpc(cancel.clone()).await?;
        assert_eq!(reply["operation"]["state"], "cancelled");
    }
    assert_eq!(error(pair.rpc(confirm(&draft)).await), "expired");
    assert_eq!(pair.status().await?["revision"], 0);
    assert!(store.get::<Value>("collection.schedule.v1")?.is_none());
    let rows = store.audit()?;
    assert_eq!(rows.len(), old + 2);
    assert_eq!(rows[0].operation.as_deref(), Some(id));
    assert_eq!(rows[0].status, "cancelled");
    Ok(())
}

#[tokio::test]
async fn passive_probe_access_is_independent_of_spend_and_native_checks() -> Result<()> {
    let pair = Pair::connect().await?;
    pair.delegate(&["probes.read"])?;
    let status = pair
        .rpc(json!({"type":"query","action":"probes.status","input":{}}))
        .await?;
    assert_eq!(status["result"]["automatic"], false);
    for (command, action) in [
        ("query", "probes.window"),
        ("query", "probes.inspect"),
        ("preview", "probes.arm"),
        ("preview", "probes.run"),
        ("preview", "probes.disarm"),
        ("query", "notifications.status"),
    ] {
        let req = json!({"type":command,"action":action,"input":{}});
        assert_eq!(error(pair.rpc(req).await), "forbidden");
    }
    pair.delegate(&["probes.arm", "probes.run"])?;
    let plan = json!({"kind":"lmfpd","model":"test-a","every":60,
        "max_runs":1,"cost_microusd":1,"daily_microusd":1});
    for (action, input) in [
        ("probes.arm", json!({"config":plan,"paid":false})),
        ("probes.run", json!({"kind":"lmfpd","paid":false})),
    ] {
        let mut request = json!({"type":"preview","action":action,"input":input});
        assert_eq!(error(pair.rpc(request.clone()).await), "forbidden");
        request["input"]["paid"] = json!(true);
        request["input"]["executable"] = json!("untrusted");
        assert_eq!(error(pair.rpc(request).await), "invalid_request");
    }
    assert!(pair.leaf.core.store().get::<Value>("probes.v1")?.is_none());
    Ok(())
}

#[tokio::test]
async fn registered_hub_cannot_forward_legacy_writes_even_to_an_unenrolled_node() -> Result<()> {
    let pair = Pair::connect().await?;
    let leaf = &pair.leaf.core.node.id;
    let store = pair.hub.core.store();
    // Simulate an enrollment after issuing a v1 preview. Admission must be
    // checked at confirmation too, including a browser remembered before it.
    let operation = || {
        Rpc::new(
            "invoke",
            json!({"node": pair.hub.core.node.id, "capability":"plugin.disable","input":{"id":"analysis"}}),
        )
    };
    let before = pair.hub.dispatch(operation(), false).await?;
    assert_eq!(before["status"], "preview");
    let id = before["operation_id"].as_str().unwrap();
    store.set("console.identity.v1", &json!({"enrolled":true}))?;
    assert_eq!(
        error(pair.hub.dispatch(operation(), false).await),
        "forbidden"
    );
    assert_eq!(
        pair.hub.dispatch(operation(), true).await?["status"],
        "preview"
    );
    for node in [&pair.hub.core.node.id, leaf] {
        let confirm = Rpc::new("confirm", json!({"node":node,"operation_id":id}));
        assert_eq!(error(pair.hub.dispatch(confirm, false).await), "forbidden");
    }
    let read = Rpc::new(
        "invoke",
        json!({"node":leaf,"capability":"plugin.enable","input":{"id":"test"}}),
    );
    assert_eq!(error(pair.hub.dispatch(read, false).await), "forbidden");
    Ok(())
}
