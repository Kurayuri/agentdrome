//! Isolated loopback-only tests of live trust changes and the dedicated
//! enrollment protocol. No application RPC is needed to request admission.
use super::*;
use serde_json::json;
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};
use uuid::Uuid;

fn node(role: Role) -> Node {
    Node {
        id: Uuid::new_v4().to_string(),
        name: "fixture".into(),
        role,
        online: true,
        last_seen: 0,
    }
}

fn network(me: Node) -> Result<Arc<Network>> {
    let identity = Identity::load(tempfile::tempdir()?.path(), &me)?;
    Network::new(me, identity, vec![])
}

fn peer(network: &Network, addr: Option<SocketAddr>) -> Peer {
    Peer {
        identity: network.identity.public.clone(),
        endpoint: addr.map(|a| format!("wss://{a}")),
    }
}

#[derive(Default)]
struct Echo {
    proposals: Mutex<Vec<(String, EnrollmentAction)>>,
    calls: AtomicUsize,
    entered: Notify,
}

#[async_trait]
impl Handler for Echo {
    async fn handle(&self, sender: &str, request: Request, _: Events) -> Outcome<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if request.method == "hold" {
            self.entered.notify_one();
            std::future::pending::<()>().await;
        }
        Ok(json!({"sender":sender, "echo":request.params}))
    }
}

#[async_trait]
impl EnrollmentHandler for Echo {
    async fn enroll(&self, node: PublicIdentity, request: EnrollmentRequest) -> EnrollmentStatus {
        self.proposals
            .lock()
            .unwrap()
            .push((node.id, request.action));
        match request.action {
            EnrollmentAction::Apply if request.invite == "a".repeat(64) => {
                EnrollmentStatus::Pending
            }
            EnrollmentAction::Apply => EnrollmentStatus::Expired,
            EnrollmentAction::Status | EnrollmentAction::Ack => EnrollmentStatus::Approved,
            EnrollmentAction::Cancel => EnrollmentStatus::Cancelled,
        }
    }
}

fn application() -> EnrollmentRequest {
    EnrollmentRequest {
        invite: "a".repeat(64),
        action: EnrollmentAction::Apply,
        scopes: vec![
            "inspect".into(),
            "data.read:example".into(),
            "data.write:example:default".into(),
        ],
    }
}

async fn listen(hub: &Arc<Network>, echo: &Arc<Echo>) -> Result<Peer> {
    let address = hub
        .start_with_enrollment(Some("127.0.0.1:0".parse()?), echo.clone(), echo.clone())
        .await?;
    Ok(peer(hub, address))
}

async fn until(condition: impl Fn() -> bool) -> Result<()> {
    timeout(Duration::from_secs(6), async {
        while !condition() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn proposals_require_both_pins_and_never_grant_rpc_access() -> Result<()> {
    let hub = network(node(Role::Hub))?;
    let leaf = network(node(Role::Node))?;
    let echo = Arc::new(Echo::default());
    let target = listen(&hub, &echo).await?;
    leaf.start(None, echo.clone()).await?;

    let mut other_pin = target.clone();
    other_pin.identity.certificate = network(hub.me.clone())?.identity.public.certificate.clone();
    assert!(leaf.enroll(&other_pin, application()).await.is_err());
    let mut other_id = target.clone();
    other_id.identity.id = Uuid::new_v4().to_string();
    assert!(leaf.enroll(&other_id, application()).await.is_err());

    // Advertise the correct public certificate but use a different private
    // key. The proof of possession must fail before the callback can run.
    let mut wrong_key = Identity::load(tempfile::tempdir()?.path(), &leaf.me)?;
    wrong_key.public = leaf.identity.public.clone();
    let impostor = Network::new(leaf.me.clone(), wrong_key, vec![])?;
    assert!(impostor.enroll(&target, application()).await.is_err());
    assert!(echo.proposals.lock().unwrap().is_empty());

    for scopes in [
        vec!["example:".to_string()],
        vec!["example:a:b:c".to_string()],
        vec!["example:a:".to_string()],
        vec!["first".to_string(), "first".to_string()],
        vec!["example:path:/project".to_string()],
        (0..129).map(|index| format!("scope{index}")).collect(),
    ] {
        let invalid = EnrollmentRequest {
            scopes,
            ..application()
        };
        assert!(leaf.enroll(&target, invalid).await.is_err());
    }
    assert!(echo.proposals.lock().unwrap().is_empty());

    use EnrollmentAction as A;
    use EnrollmentStatus as S;
    for (action, expected) in [
        (A::Apply, S::Pending),
        (A::Status, S::Approved),
        (A::Ack, S::Approved),
        (A::Cancel, S::Cancelled),
    ] {
        let request = EnrollmentRequest {
            action,
            ..application()
        };
        assert_eq!(leaf.enroll(&target, request).await?, expected);
        assert_eq!(
            echo.proposals.lock().unwrap().last(),
            Some(&(leaf.me.id.clone(), action))
        );
    }
    assert_eq!(echo.proposals.lock().unwrap().len(), 4);
    assert!(hub.peers().is_empty() && leaf.peers().is_empty());
    assert!(hub.session_id(&leaf.me.id).is_none() && leaf.hub_session().is_none());
    assert_eq!(
        leaf.call(&hub.me.id, Request::new("test", json!({})), None)
            .await
            .unwrap_err()
            .code,
        "offline"
    );
    assert_eq!(echo.calls.load(Ordering::SeqCst), 0);

    // An ordinary listener never falls back to the invitation protocol,
    // even when an otherwise trusted node initiates the exchange.
    let legacy = network(node(Role::Hub))?;
    legacy.replace_peers(vec![peer(&leaf, None)])?;
    let addr = legacy
        .start(Some("127.0.0.1:0".parse()?), echo.clone())
        .await?;
    assert!(
        leaf.enroll(&peer(&legacy, addr), application())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn an_unfinished_handshake_cannot_join_a_recreated_trust_set() -> Result<()> {
    use crate::identity::SERVER_NAME;
    use futures_util::StreamExt;
    use rustls::pki_types::ServerName;
    use tokio_tungstenite::client_async;

    let hub = network(node(Role::Hub))?;
    let leaf = network(node(Role::Node))?;
    let echo = Arc::new(Echo::default());
    let target = listen(&hub, &echo).await?;
    hub.replace_peers(vec![peer(&leaf, None)])?;
    let connector = TlsConnector::from(leaf.identity.client(&target)?);
    let stream = connector
        .connect(
            ServerName::try_from(SERVER_NAME)?,
            links::dial(&target).await?,
        )
        .await?;
    // TLS authenticated the old trust snapshot. Hold back the WebSocket
    // upgrade until the same certificate is removed and approved again.
    hub.replace_peers(vec![])?;
    hub.replace_peers(vec![peer(&leaf, None)])?;
    let (mut socket, _) = client_async(target.endpoint.unwrap(), stream).await?;
    let first = timeout(Duration::from_secs(2), socket.next()).await?;
    assert!(first.is_none_or(|frame| frame.is_err()));
    assert!(hub.session_id(&leaf.me.id).is_none());
    Ok(())
}

#[tokio::test]
async fn live_pair_revocation_and_repair_do_not_replay_or_disturb_other_sessions() -> Result<()> {
    let hub = network(node(Role::Hub))?;
    let leaf = network(node(Role::Node))?;
    let other = network(node(Role::Node))?;
    let echo = Arc::new(Echo::default());
    let target = listen(&hub, &echo).await?;
    leaf.start(None, echo.clone()).await?;
    other.start(None, echo.clone()).await?;
    let a = peer(&leaf, None);
    let b = peer(&other, None);
    hub.replace_peers(vec![a.clone()])?;
    leaf.replace_peers(vec![target.clone()])?;
    until(|| hub.session_id(&a.identity.id).is_some() && leaf.hub_session().is_some()).await?;
    let first = hub.session_id(&a.identity.id).unwrap();

    let mut committed = false;
    assert!(
        hub.replace_peers_with(vec![a.clone(), a.clone()], || {
            committed = true;
            Ok(())
        })
        .is_err()
    );
    assert!(!committed);
    assert!(
        hub.replace_peers_with(vec![], || anyhow::bail!("write failed"))
            .is_err()
    );
    assert!(hub.peers() == [a.clone()]);
    hub.replace_peers(vec![a.clone(), b.clone()])?;
    other.replace_peers(vec![target.clone()])?;
    until(|| hub.session_id(&b.identity.id).is_some() && other.hub_session().is_some()).await?;
    assert_eq!(
        hub.session_id(&a.identity.id).as_deref(),
        Some(first.as_str())
    );
    let untouched = hub.session_id(&b.identity.id);

    let sender = hub.clone();
    let id = a.identity.id.clone();
    let inflight = tokio::spawn(async move {
        sender
            .call(&id, Request::new("hold", json!({})), None)
            .await
    });
    timeout(Duration::from_secs(5), echo.entered.notified()).await?;
    hub.replace_peers(vec![b.clone()])?;
    assert!(hub.session_id(&a.identity.id).is_none());
    let error = timeout(Duration::from_secs(2), inflight)
        .await??
        .unwrap_err();
    assert_eq!(error.code, "outcome_unknown");
    until(|| leaf.hub_session().is_none()).await?;
    hub.replace_peers(vec![b.clone(), a.clone()])?;
    until(|| hub.session_id(&a.identity.id).is_some() && leaf.hub_session().is_some()).await?;
    assert_ne!(hub.session_id(&a.identity.id), Some(first.clone()));
    assert_eq!(hub.session_id(&b.identity.id), untouched);
    let test = || Request::new("test", json!({}));
    let denied = hub
        .call_session(&a.identity.id, &first, test(), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, "offline");
    assert_eq!(echo.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        hub.call(&a.identity.id, test(), None).await?["sender"],
        hub.me.id
    );
    assert_eq!(
        hub.call(&b.identity.id, test(), None).await?["sender"],
        hub.me.id
    );
    Ok(())
}

#[tokio::test]
async fn replacing_a_hub_with_the_same_uuid_keeps_the_previous_session_closed() -> Result<()> {
    let hub = network(node(Role::Hub))?;
    let replacement = network(hub.me.clone())?;
    let leaf = network(node(Role::Node))?;
    let echo = Arc::new(Echo::default());
    let original = listen(&hub, &echo).await?;
    let updated = listen(&replacement, &echo).await?;
    hub.replace_peers(vec![peer(&leaf, None)])?;
    replacement.replace_peers(vec![peer(&leaf, None)])?;
    leaf.start(None, echo.clone()).await?;
    leaf.replace_peers(vec![original])?;
    until(|| leaf.hub_session().is_some()).await?;
    let before = leaf.hub_session().unwrap();
    let old = leaf.channel(&before.id)?;
    leaf.replace_peers(vec![updated])?;
    assert!(!old.is_open());
    until(|| leaf.hub_session().is_some() && hub.session_id(&leaf.me.id).is_none()).await?;
    let after = leaf.hub_session().unwrap();
    assert_eq!(before.id, after.id);
    assert_ne!(before.destination, after.destination);
    assert_ne!(before.session_id, after.session_id);
    let send = || Request::new("send", json!({"batch":"original"}));
    assert_eq!(old.call(send(), None).await.unwrap_err().code, "offline");
    assert_eq!(
        leaf.call_session(&before.id, &before.session_id, send(), None)
            .await
            .unwrap_err()
            .code,
        "offline"
    );
    assert_eq!(echo.calls.load(Ordering::SeqCst), 0);
    leaf.replace_peers(Vec::new())?;
    assert!(leaf.hub().is_none() && leaf.hub_identity().is_none());
    until(|| replacement.session_id(&leaf.me.id).is_none()).await
}

#[test]
fn only_structured_enrollment_messages_and_plain_wss_targets_are_allowed() -> Result<()> {
    let hub = network(node(Role::Hub))?;
    let mut target = peer(&hub, None);
    for url in [
        "http://host/",
        "wss://name@host/",
        "wss://host/path/..",
        "wss://host:0",
        "wss://host?target=example",
        "wss://host/#token=data",
        "wss://host/other",
    ] {
        target.endpoint = Some(url.to_owned());
        assert!(target.dial_url().is_err(), "{url}");
    }
    let mut request = serde_json::to_value(application())?;
    request["method"] = json!("invoke");
    assert!(serde_json::from_value::<EnrollmentRequest>(request).is_err());
    Ok(())
}
