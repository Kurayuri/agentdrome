//! WebSocket pairs over in-memory streams exercise the real dispatch loop,
//! without using a TCP listener, user files or external services.
use super::*;
use async_trait::async_trait;
use serde_json::json;
use tokio::{sync::Semaphore, task::JoinHandle};
use tokio_tungstenite::tungstenite::protocol::Role;

mod guarded;

struct Controlled {
    started: Semaphore,
    resume: Semaphore,
    stopped: Semaphore,
}

struct Signal<'a>(&'a Semaphore);
impl Drop for Signal<'_> {
    fn drop(&mut self) {
        self.0.add_permits(1);
    }
}

#[async_trait]
impl Handler for Controlled {
    async fn handle(&self, _: &str, request: Request, events: Events) -> Outcome<Value> {
        match request.method.as_str() {
            "hold" | "burst" => {
                let _signal = Signal(&self.stopped);
                self.started.add_permits(1);
                if request.method == "burst" {
                    for i in 0..128 {
                        if events.send(json!(i).into()).await.is_err() {
                            break;
                        }
                    }
                }
                self.resume.acquire().await.unwrap().forget();
            }
            "ordered" | "bulk" => {
                let count = if request.method == "bulk" { 1024 } else { 12 };
                for i in 0..count {
                    if events.send(json!(i).into()).await.is_err() {
                        break;
                    }
                }
            }
            _ => (),
        }
        Ok(json!("ok"))
    }
}
async fn bound<T>(test: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(4), test)
        .await
        .expect("timed out")
}
async fn signal(signal: &Semaphore, n: usize) {
    bound(signal.acquire_many(n as u32)).await.unwrap().forget();
}

struct Pair {
    client: Channel,
    server: Channel,
    handler: Arc<Controlled>,
    tasks: [JoinHandle<()>; 2],
}
impl Drop for Pair {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl Pair {
    async fn open() -> Self {
        Self::with_server(None).await
    }
    async fn with_server(server_handler: Option<Arc<dyn Handler>>) -> Self {
        let (a, b) = tokio::io::duplex(65536);
        let a = WebSocketStream::from_raw_socket(a, Role::Client, Some(config())).await;
        let b = WebSocketStream::from_raw_socket(b, Role::Server, Some(config())).await;
        let handler = Arc::new(Controlled {
            started: Semaphore::new(0),
            resume: Semaphore::new(0),
            stopped: Semaphore::new(0),
        });
        let (mut a_session, mut b_session) = (Session::new(), Session::new());
        let (client, server) = (a_session.channel(), b_session.channel());
        let a_handler = handler.clone();
        let b_handler = server_handler.unwrap_or_else(|| handler.clone());
        let tasks = [
            tokio::spawn(async move { a_session.run(a, "server", a_handler).await }),
            tokio::spawn(async move { b_session.run(b, "client", b_handler).await }),
        ];
        Self {
            client,
            server,
            handler,
            tasks,
        }
    }
    fn submit(&self, action: &'static str, events: Option<Events>) -> JoinHandle<Outcome<Value>> {
        let channel = self.client.clone();
        tokio::spawn(async move { channel.call(Request::new(action, json!({})), events).await })
    }
    async fn echo(&self) {
        let result = bound(self.submit("echo", None)).await.unwrap().unwrap();
        assert_eq!(result, "ok");
    }
}

#[tokio::test]
async fn excess_request_is_busy_without_interrupting_inflight_commands() {
    let link = Pair::open().await;
    let calls: Vec<_> = (0..MAX_INBOUND)
        .map(|_| link.submit("hold", None))
        .collect();
    signal(&link.handler.started, MAX_INBOUND).await;
    let error = bound(link.submit("echo", None)).await.unwrap().unwrap_err();
    assert_eq!(error.code, "busy");
    assert!(link.client.is_open());
    link.handler.resume.add_permits(MAX_INBOUND);
    for call in calls {
        assert_eq!(bound(call).await.unwrap().unwrap(), "ok");
    }
    link.echo().await;
}

#[tokio::test(start_paused = true)]
async fn slow_http_reader_cancels_only_its_own_stream() {
    let link = Pair::open().await;
    let (send, _slow) = mpsc::channel(1);
    let burst = link.submit("burst", Some(send));
    signal(&link.handler.started, 1).await;
    link.echo().await;
    let error = timeout(Duration::from_secs(15), burst)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, "slow_consumer");
    signal(&link.handler.stopped, 1).await;
    link.echo().await;
}

#[tokio::test]
async fn closed_consumer_cancels_upstream_before_first_chunk() {
    let link = Pair::open().await;
    let (send, consumer) = mpsc::channel(1);
    let waiting = link.submit("hold", Some(send));
    signal(&link.handler.started, 1).await;
    drop(consumer);
    let error = bound(waiting).await.unwrap().unwrap_err();
    assert_eq!(error.code, "cancelled");
    signal(&link.handler.stopped, 1).await;
    link.echo().await;
}

#[tokio::test]
async fn dropped_stream_future_cancels_upstream() {
    let link = Pair::open().await;
    let (send, _consumer) = mpsc::channel(1);
    let waiting = link.submit("hold", Some(send));
    signal(&link.handler.started, 1).await;
    waiting.abort();
    signal(&link.handler.stopped, 1).await;
    link.echo().await;
}

#[tokio::test]
async fn successful_response_follows_all_events_in_order() {
    let link = Pair::open().await;
    let (send, mut consumer) = mpsc::channel(1);
    let waiting = link.submit("ordered", Some(send));
    for i in 0..12 {
        assert_eq!(
            bound(consumer.recv()).await.unwrap().into_value().unwrap(),
            json!(i)
        );
    }
    assert_eq!(bound(waiting).await.unwrap().unwrap(), "ok");
    assert!(bound(consumer.recv()).await.is_none());
}

#[tokio::test]
async fn a_burst_of_small_frames_survives_temporary_reader_backpressure() {
    let link = Pair::open().await;
    let (send, mut consumer) = mpsc::channel(1);
    let result = link.submit("bulk", Some(send));
    // Even a healthy HTTP client may not get polled before a whole SSE
    // response arrives. Other RPCs on the link must still make progress.
    tokio::time::sleep(Duration::from_millis(20)).await;
    link.echo().await;
    if result.is_finished() {
        panic!("premature response: {:?}", result.await.unwrap());
    }
    for i in 0..1024 {
        assert_eq!(
            bound(consumer.recv()).await.unwrap().into_value().unwrap(),
            json!(i)
        );
    }
    assert_eq!(bound(result).await.unwrap().unwrap(), "ok");
    assert!(bound(consumer.recv()).await.is_none());
}

#[tokio::test]
async fn disconnect_aborts_streams_and_disambiguates_pending_from_unsent() {
    let link = Pair::open().await;
    let (send, _consumer) = mpsc::channel(1);
    let waiting = link.submit("hold", Some(send));
    signal(&link.handler.started, 1).await;
    link.tasks[1].abort();
    signal(&link.handler.stopped, 1).await;
    let error = bound(waiting).await.unwrap().unwrap_err();
    assert_eq!(error.code, "outcome_unknown");
    assert!(!link.server.is_open());
    let error = bound(link.submit("echo", None)).await.unwrap().unwrap_err();
    assert_eq!(error.code, "offline");
    assert_ne!(link.client.session, Session::new().channel().session);
}

#[tokio::test]
async fn revoked_channels_do_not_start_queued_dispatches() {
    let controlled = Arc::new(Controlled {
        started: Semaphore::new(0),
        resume: Semaphore::new(1),
        stopped: Semaphore::new(0),
    });
    let handler: Arc<dyn Handler> = controlled.clone();
    let mut inbound = Inbound::default();
    let session = Session::new();
    let channel = session.channel();
    let packet = inbound.request(
        Uuid::new_v4(),
        Request::new("hold", Value::Null),
        false,
        "peer",
        &handler,
        &channel,
    );
    assert!(packet.is_none());
    channel.revoke();
    bound(inbound.tasks.join_next()).await.unwrap().unwrap();
    assert_eq!(controlled.started.available_permits(), 0);
    assert!(!channel.is_open());
}

#[tokio::test]
async fn oversized_request_does_not_drop_the_connection() {
    let link = Pair::open().await;
    let request = Request::new("large", Value::String("x".repeat(MAX_FRAME)));
    let error = bound(link.client.call(request, None)).await.unwrap_err();
    assert_eq!(error.code, "size_limit");
    link.echo().await;
}
