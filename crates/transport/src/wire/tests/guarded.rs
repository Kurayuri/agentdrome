//! Revoke at each local wait point. The tests use real WebSockets over
//! in-memory duplex pipes and never need a listener or an external service.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::DuplexStream;

#[derive(Default)]
struct Gate {
    closed: AtomicBool,
    writing: AtomicBool,
    first_write: tokio::sync::Notify,
}

impl Gate {
    fn event(self: &Arc<Self>, i: usize) -> Delivery {
        let gate = self.clone();
        Delivery::guarded(
            json!(i),
            Arc::new(move || {
                if gate.closed.load(Ordering::Acquire) {
                    return Err(Fault::new("forbidden", "local-only diagnostic"));
                }
                if gate.writing.load(Ordering::Acquire) {
                    gate.first_write.notify_one();
                }
                Ok(())
            }),
        )
    }

    fn revoke(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

struct Protected {
    gate: Arc<Gate>,
    count: usize,
    queued: Semaphore,
    stopped: Semaphore,
}

impl Protected {
    fn new(count: usize) -> Arc<Self> {
        Arc::new(Self {
            gate: Arc::default(),
            count,
            queued: Semaphore::new(0),
            stopped: Semaphore::new(0),
        })
    }
}

#[async_trait]
impl Handler for Protected {
    async fn handle(&self, _: &str, request: Request, events: Events) -> Outcome<Value> {
        if request.method == "echo" {
            return Ok(json!("ok"));
        }
        let _stopped = Signal(&self.stopped);
        for i in 0..self.count {
            if events.send(self.gate.event(i)).await.is_err() {
                return Err(channel::slow());
            }
        }
        self.queued.add_permits(1);
        if request.method == "blocked" {
            std::future::pending::<()>().await;
        }
        Ok(json!("restricted summary"))
    }
}

#[tokio::test(start_paused = true)]
async fn full_window_revocation_interrupts_only_the_affected_call_without_waiting_for_credit() {
    // The seventeenth event waits for credit. Another eight fill the local
    // producer queue. The caller does not read until the operation finishes.
    let handler = Protected::new(STREAM_WINDOW + 1 + 8);
    let link = Pair::with_server(Some(handler.clone())).await;
    let (tx, mut rx) = mpsc::channel(1);
    let waiting = link.submit("blocked", Some(tx));
    signal(&handler.queued, 1).await;
    link.echo().await;
    assert_eq!(rx.len(), 1);
    handler.gate.revoke();
    let fault = bound(waiting).await.unwrap().unwrap_err();
    assert_eq!(fault.code, "forbidden");
    assert!(!fault.message.contains("local-only"));
    signal(&handler.stopped, 1).await;
    assert_eq!(rx.recv().await.unwrap().into_value().unwrap(), 0);
    assert!(rx.recv().await.is_none());
    link.echo().await;
}

#[tokio::test]
async fn full_socket_queue_rechecks_before_enqueuing() {
    let id = Uuid::new_v4();
    let gate = Arc::new(Gate::default());
    let (events, rx) = mpsc::channel(1);
    let (tx, mut pending) = mpsc::channel(1);
    tx.send(Packet::Credit { id }).await.unwrap();
    events.send(gate.event(0)).await.unwrap();
    drop(events);
    let mut ticket = Ticket::default();
    let mut pump = std::pin::pin!(ticket.forward(id, rx, None, &tx));
    assert!(futures_util::poll!(&mut pump).is_pending());
    gate.revoke();
    assert!(matches!(pending.recv().await, Some(Packet::Credit { .. })));
    assert_eq!(bound(pump).await.unwrap_err().code, "forbidden");
    assert!(pending.try_recv().is_err());
}

async fn packet(socket: &mut WebSocketStream<DuplexStream>) -> Value {
    loop {
        match bound(socket.next()).await.unwrap().unwrap() {
            Message::Binary(data) => return serde_json::from_slice(&data).unwrap(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

#[tokio::test]
async fn socket_writer_denies_late_frames_and_success_after_the_producer_exited() {
    // Exercise both a trailing response and additional queued events. The
    // first accepted frame fits only partly, blocking flush until we read.
    for count in [1, 3] {
        let mut session = Session::new();
        let id = Uuid::new_v4();
        let producer = Protected::new(count);
        let handler: Arc<dyn Handler> = producer.clone();
        let mut inbound = Inbound::default();
        assert!(
            inbound
                .request(
                    id,
                    Request::new("queued", Value::Null),
                    true,
                    "client",
                    &handler,
                    &session.channel,
                )
                .is_none()
        );
        let done = bound(inbound.tasks.join_next_with_id()).await.unwrap();
        inbound.reap(done);
        assert!(inbound.streams.is_empty());
        assert_eq!(session.rx.len(), count + 1);
        let (a, b) = tokio::io::duplex(32);
        let mut client = WebSocketStream::from_raw_socket(a, Role::Client, Some(config())).await;
        let server = WebSocketStream::from_raw_socket(b, Role::Server, Some(config())).await;
        producer.gate.writing.store(true, Ordering::Release);
        let run = tokio::spawn(async move { session.run(server, "client", handler).await });
        bound(producer.gate.first_write.notified()).await;
        producer.gate.revoke();
        assert_eq!(
            packet(&mut client).await,
            json!({"type":"event","id":id,"event":0})
        );
        let error = packet(&mut client).await;
        assert_eq!(error["id"], json!(id));
        assert_eq!(error["result"]["Err"]["code"], "forbidden");
        assert!(!error.to_string().contains("local-only"));
        let other = Uuid::new_v4();
        let echo = Packet::Request {
            id: other,
            request: Request::new("echo", Value::Null),
            stream: false,
        };
        bound(client.send(echo.message().unwrap())).await.unwrap();
        assert_eq!(
            packet(&mut client).await,
            json!({"type":"response","id":other,"result":{"Ok":"ok"}})
        );
        run.abort();
    }
}

#[test]
fn a_local_consumer_must_admit_the_queued_value_again() {
    let gate = Arc::new(Gate::default());
    let next = gate.event(1);
    gate.revoke();
    assert_eq!(next.into_value().unwrap_err().code, "forbidden");
    assert_eq!(Delivery::from(json!(2)).into_value().unwrap(), 2);
}
