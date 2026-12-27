//! One pending map per connection. Forwarding events to a slow local consumer
//! belongs to its own call future, never to the shared WebSocket reader.
use super::{CREDIT_BATCH, Delivery, Events, Packet, STREAM_WINDOW};
use crate::Request;
use agentdrome_contracts::{Fault, Outcome, now};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

const MAX_PENDING: usize = 32;

struct Pending {
    reply: Option<oneshot::Sender<Outcome<Value>>>,
    events: Option<Events>,
}

struct Guard<'a> {
    channel: &'a Channel,
    id: Uuid,
    // Reserve space before sending the request. A dropped HTTP body can
    // cancel just its stream even while the ordinary outbound queue is full.
    cancel: Option<mpsc::Permit<'a, Packet>>,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let pending = self.channel.pending.lock().unwrap().remove(&self.id);
        if pending.is_some()
            && let Some(slot) = self.cancel.take()
        {
            slot.send(Packet::Cancel { id: self.id });
        }
    }
}

#[derive(Clone)]
pub(crate) struct Channel {
    pub(super) queue: mpsc::Sender<Packet>,
    pending: Arc<Mutex<HashMap<Uuid, Pending>>>,
    seen: Arc<AtomicI64>,
    revoked: watch::Sender<bool>,
    pub session: Uuid,
}
pub(crate) fn offline() -> Fault {
    Fault::new("offline", "Peer is offline. This operation was not queued.")
}
pub(super) fn busy() -> Fault {
    Fault::new("busy", "Peer request limit reached")
}
fn unavailable<T>(error: mpsc::error::TrySendError<T>) -> Fault {
    match error {
        mpsc::error::TrySendError::Closed(_) => offline(),
        mpsc::error::TrySendError::Full(_) => busy(),
    }
}
fn lost() -> Fault {
    Fault::new(
        "outcome_unknown",
        "Connection lost or timed out. Verify remote state before retrying.",
    )
}
fn cancelled() -> Fault {
    Fault::new("cancelled", "The stream consumer disconnected")
}
pub(super) fn slow() -> Fault {
    Fault::new("slow_consumer", "The stream exceeded its delivery buffer")
}

fn deadline(request: &Request, stream: bool) -> Duration {
    Duration::from_secs(if request.method == "confirm" {
        // Confirmation can wait up to the preview TTL, then recheck the
        // preview and apply it under separate plugin deadlines.
        330
    } else if stream {
        630
    } else {
        105
    })
}

async fn deliver(
    channel: &Channel,
    id: Uuid,
    events: Option<Events>,
    mut buffer: mpsc::Receiver<Delivery>,
) -> Outcome<()> {
    let Some(events) = events else { return Ok(()) };
    let mut delivered = 0;
    loop {
        let event = tokio::select! {
            _ = events.closed() => return Err(cancelled()),
            event = buffer.recv() => event,
        };
        let Some(event) = event else { return Ok(()) };
        timeout(Duration::from_secs(10), events.send(event))
            .await
            .map_err(|_| slow())?
            .map_err(|_| cancelled())?;
        delivered += 1;
        if delivered == CREDIT_BATCH {
            delivered = 0;
            if channel.waiting(id) {
                channel
                    .queue
                    .send(Packet::Credit { id })
                    .await
                    .map_err(|_| lost())?;
            }
        }
    }
}

impl Channel {
    pub(super) fn new() -> (Self, mpsc::Receiver<Packet>) {
        let (queue, rx) = mpsc::channel(MAX_PENDING * 2);
        (
            Self {
                queue,
                pending: Default::default(),
                seen: Arc::new(AtomicI64::new(now())),
                revoked: watch::channel(false).0,
                session: Uuid::new_v4(),
            },
            rx,
        )
    }
    pub fn is_open(&self) -> bool {
        !*self.revoked.borrow() && !self.queue.is_closed()
    }
    pub(crate) fn revoke(&self) {
        self.revoked.send_replace(true);
        self.disconnect();
    }
    pub(crate) async fn revoked(&self) {
        let mut state = self.revoked.subscribe();
        let _ = state.wait_for(|revoked| *revoked).await;
    }
    pub fn last_seen(&self) -> i64 {
        self.seen.load(Ordering::Relaxed)
    }
    pub(super) fn seen(&self) {
        self.seen.store(now(), Ordering::Relaxed);
    }
    pub(super) fn disconnect(&self) {
        self.pending.lock().unwrap().clear();
    }
    pub(super) fn waiting(&self, id: Uuid) -> bool {
        self.pending.lock().unwrap().contains_key(&id)
    }
    pub(super) fn resolve(&self, id: Uuid, result: Outcome<Value>) {
        if let Some(reply) = self
            .pending
            .lock()
            .unwrap()
            .remove(&id)
            .and_then(|p| p.reply)
        {
            let _ = reply.send(result);
        }
    }
    pub(super) fn event(&self, id: Uuid, event: Value) {
        let mut pending = self.pending.lock().unwrap();
        let Some(call) = pending.get_mut(&id) else {
            return;
        };
        let Some(events) = call.events.as_ref() else {
            return;
        };
        if let Err(error) = events.try_send(event.into()) {
            let fault = match error {
                mpsc::error::TrySendError::Closed(_) => cancelled(),
                mpsc::error::TrySendError::Full(_) => slow(),
            };
            // Leave the entry for Guard::drop, which owns the reserved
            // cancellation permit. Ignore subsequent events meanwhile.
            call.events = None;
            if let Some(reply) = call.reply.take() {
                let _ = reply.send(Err(fault));
            }
        }
    }
    pub async fn call(&self, request: Request, events: Option<Events>) -> Outcome<Value> {
        let id = Uuid::new_v4();
        let stream = events.is_some();
        let limit = deadline(&request, stream);
        let cancel = match events.as_ref() {
            Some(events) if events.is_closed() => return Err(cancelled()),
            Some(_) => Some(self.queue.try_reserve().map_err(unavailable)?),
            None => None,
        };
        let (reply, rx) = oneshot::channel();
        let (tx, buffer) = mpsc::channel(STREAM_WINDOW);
        {
            let mut pending = self.pending.lock().unwrap();
            if !self.is_open() {
                return Err(offline());
            }
            if pending.len() >= MAX_PENDING {
                return Err(busy());
            }
            pending.insert(
                id,
                Pending {
                    reply: Some(reply),
                    events: stream.then_some(tx),
                },
            );
        }
        let mut guard = Guard {
            channel: self,
            id,
            cancel: None,
        };
        self.queue
            .try_send(Packet::Request {
                id,
                request,
                stream,
            })
            .map_err(unavailable)?;
        guard.cancel = cancel;
        let response = async { rx.await.map_err(|_| lost())? };
        let (result, ()) = tokio::select! {
            biased;
            _ = self.revoked() => return Err(lost()),
            reply = timeout(limit, async {
                tokio::try_join!(response, deliver(self, id, events, buffer))
            }) => reply.map_err(|_| lost())??,
        };
        Ok(result)
    }
}
