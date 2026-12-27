use agentdrome_contracts::{Node, Outcome, Role};
use agentdrome_transport::{Events, Handler, Identity, Network, Peer, Request};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

struct Echo;
#[async_trait]
impl Handler for Echo {
    async fn handle(&self, peer: &str, request: Request, events: Events) -> Outcome<Value> {
        if request.method == "stream" {
            let _ = events.send(json!({"index":1}).into()).await;
        }
        Ok(json!({"from":peer,"echo":request.params}))
    }
}
fn node(role: Role) -> Node {
    Node {
        id: uuid::Uuid::new_v4().to_string(),
        name: "test".into(),
        role,
        online: true,
        last_seen: 0,
    }
}

#[test]
fn durable_destination_survives_endpoint_changes_but_not_repairing() -> Result<()> {
    let leaf = node(Role::Node);
    let hub = node(Role::Hub);
    let home = tempfile::tempdir()?;
    let original = Identity::load(tempfile::tempdir()?.path(), &hub)?.public;
    let replacement = Identity::load(tempfile::tempdir()?.path(), &hub)?.public;
    let paired = |identity, port| {
        Network::new(
            leaf.clone(),
            Identity::load(home.path(), &leaf)?,
            vec![Peer {
                identity,
                endpoint: Some(format!("wss://127.0.0.1:{port}")),
            }],
        )
    };
    let first = paired(original.clone(), 5000)?.hub_identity();
    assert!(first.is_some());
    assert_eq!(first, paired(original, 5001)?.hub_identity());
    assert_ne!(first, paired(replacement, 5000)?.hub_identity());
    Ok(())
}
#[tokio::test]
async fn authorized_pair_can_call_both_ways_with_authenticated_identity() -> Result<()> {
    let hub_dir = tempfile::tempdir()?;
    let node_dir = tempfile::tempdir()?;
    let center = node(Role::Hub);
    let agent = node(Role::Node);
    let c = Identity::load(hub_dir.path(), &center)?;
    let a = Identity::load(node_dir.path(), &agent)?;
    let public = c.public.clone();
    let identity = format!("{}:{}", center.id, public.fingerprint()?);
    let hub = Network::new(
        center.clone(),
        c,
        vec![Peer {
            identity: a.public.clone(),
            endpoint: None,
        }],
    )?;
    assert!(hub.hub_identity().is_none());
    assert!(hub.session_id(&agent.id).is_none());
    assert!(
        hub.call(&agent.id, Request::new("unknown", json!({})), None)
            .await
            .is_err()
    );
    let addr = hub
        .start(Some("127.0.0.1:0".parse()?), Arc::new(Echo))
        .await?
        .unwrap();
    let leaf = Network::new(
        agent.clone(),
        a,
        vec![Peer {
            identity: public,
            endpoint: Some(format!("wss://{addr}")),
        }],
    )?;
    assert_eq!(leaf.hub_identity(), Some(identity));
    assert!(leaf.session_id(&center.id).is_none());
    leaf.start(None, Arc::new(Echo)).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(leaf.nodes()[1].online && hub.nodes()[1].online) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let initial = leaf.session_id(&center.id).unwrap();
    let (events, mut rx) = tokio::sync::mpsc::channel(1);
    let response = hub
        .call(
            &agent.id,
            Request::new("stream", json!({"node":"forged"})),
            Some(events),
        )
        .await?;
    assert_eq!(response["from"], center.id);
    assert_eq!(rx.recv().await.unwrap().into_value().unwrap()["index"], 1);
    let response = leaf
        .call(&center.id, Request::new("normal", json!({"ok":true})), None)
        .await?;
    assert_eq!(response["from"], agent.id);
    assert_eq!(response["echo"]["ok"], true);
    assert_eq!(leaf.session_id(&center.id), Some(initial));
    Ok(())
}
