//! Bounded, bidirectional request channel. Reconnecting creates fresh pending
//! and inbound task maps. The transport never replays a command.
mod channel;
#[cfg(test)]
mod tests;

use super::{Handler, Request};
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
pub(crate) use channel::{Channel, offline};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Semaphore, mpsc},
    task::{AbortHandle, Id, JoinError, JoinSet},
    time::{Instant, interval, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use uuid::Uuid;

const MAX_INBOUND: usize = 24;
// Per RPC, never a connection-wide queue. A Credit returns half a window
// once the receiver has actually handed those events to its HTTP writer.
const STREAM_WINDOW: usize = 16;
const CREDIT_BATCH: usize = STREAM_WINDOW / 2;

pub(crate) fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Packet {
    Request {
        id: Uuid,
        request: Request,
        #[serde(default)]
        stream: bool,
    },
    Response {
        id: Uuid,
        result: Outcome<Value>,
    },
    Event {
        id: Uuid,
        event: Value,
    },
    Credit {
        id: Uuid,
    },
    Cancel {
        id: Uuid,
    },
}
impl Packet {
    fn message(&self) -> Option<Message> {
        let payload = serde_json::to_vec(self).ok()?;
        (payload.len() <= MAX_FRAME).then(|| Message::Binary(payload.into()))
    }
}
pub type Events = mpsc::Sender<Value>;

/// Only a streaming request is individually cancellable. On connection loss
/// the host owns the lifetime of already confirmed mutations.
#[derive(Default)]
struct Inbound {
    tasks: JoinSet<()>,
    streams: HashMap<Uuid, Outbound>,
}

struct Outbound {
    task: AbortHandle,
    window: Arc<Semaphore>,
}

impl Inbound {
    fn reap(&mut self, joined: Result<(Id, ()), JoinError>) {
        let id = match joined {
            Ok((id, ())) => id,
            Err(error) => error.id(),
        };
        self.streams.retain(|_, stream| stream.task.id() != id);
    }

    fn cancel(&mut self, id: Uuid) {
        if let Some(stream) = self.streams.remove(&id) {
            stream.task.abort();
        }
    }

    fn credit(&self, id: Uuid) {
        if let Some(stream) = self.streams.get(&id)
            && stream.window.available_permits() <= STREAM_WINDOW - CREDIT_BATCH
        {
            stream.window.add_permits(CREDIT_BATCH);
        }
    }

    fn request(
        &mut self,
        id: Uuid,
        request: Request,
        stream: bool,
        peer: &str,
        handler: &Arc<dyn Handler>,
        channel: &Channel,
    ) -> Option<Packet> {
        while let Some(joined) = self.tasks.try_join_next_with_id() {
            self.reap(joined);
        }
        if self.tasks.len() >= MAX_INBOUND || self.streams.contains_key(&id) {
            return Some(Packet::Response {
                id,
                result: Err(channel::busy()),
            });
        }
        let channel = channel.clone();
        let tx = channel.queue.clone();
        let handler = handler.clone();
        let peer = peer.to_owned();
        let window = stream.then(|| Arc::new(Semaphore::new(STREAM_WINDOW)));
        let send_window = window.clone();
        let task = self.tasks.spawn(async move {
            let (events, mut rx) = mpsc::channel(8);
            let dispatch = handler.handle(&peer, request, events);
            let pump = async {
                while let Some(event) = rx.recv().await {
                    if let Some(window) = &send_window {
                        // Only this sender waits. The shared socket is free to
                        // handle cancellation, credit and unrelated commands.
                        // A batch can take up to eight per-event delivery
                        // timeouts. The consumer closes the request sooner if stuck.
                        let Ok(Ok(permit)) =
                            timeout(Duration::from_secs(90), window.acquire()).await
                        else {
                            return Err(channel::slow());
                        };
                        permit.forget();
                    }
                    if tx.send(Packet::Event { id, event }).await.is_err() {
                        return Err(offline());
                    }
                }
                Ok(())
            };
            // A queued task may not have polled the handler yet when its
            // channel is revoked. Do not dispatch it under a new pairing.
            let (result, sent) = tokio::select! {
                biased;
                _ = channel.revoked() => return,
                result = async { tokio::join!(dispatch, pump) } => result,
            };
            let result = sent.and(result);
            let _ = tx.send(Packet::Response { id, result }).await;
        });
        if let Some(window) = window {
            self.streams.insert(id, Outbound { task, window });
        }
        None
    }
}

pub(crate) struct Session {
    channel: Channel,
    rx: mpsc::Receiver<Packet>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.rx.close();
        self.channel.disconnect();
    }
}
impl Session {
    pub fn new() -> Self {
        let (channel, rx) = Channel::new();
        Self { channel, rx }
    }
    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
    fn incoming(
        &self,
        packet: Packet,
        inbound: &mut Inbound,
        peer: &str,
        handler: &Arc<dyn Handler>,
    ) -> Option<Packet> {
        match packet {
            Packet::Response { id, result } => self.channel.resolve(id, result),
            Packet::Event { id, event } => self.channel.event(id, event),
            Packet::Credit { id } => inbound.credit(id),
            Packet::Cancel { id } => inbound.cancel(id),
            Packet::Request {
                id,
                request,
                stream,
            } => {
                return inbound.request(id, request, stream, peer, handler, &self.channel);
            }
        }
        None
    }

    fn encode(&self, packet: Packet, inbound: &mut Inbound) -> Option<Message> {
        // A cancelled or timed out caller must not start a fresh operation
        // while the socket is still draining an earlier queue.
        if !self.channel.is_open() {
            return None;
        }
        if let Packet::Request { id, .. } = &packet
            && !self.channel.waiting(*id)
        {
            return None;
        }
        if let Some(message) = packet.message() {
            return Some(message);
        }
        // An oversized local payload is a failure for one call, not every
        // in-flight operation sharing the socket.
        let fault = Fault::new("size_limit", "Peer message exceeds the size limit");
        let id = match packet {
            Packet::Request { id, .. } => {
                self.channel.resolve(id, Err(fault));
                return None;
            }
            Packet::Event { id, .. } => {
                inbound.cancel(id);
                id
            }
            Packet::Response { id, .. } => id,
            Packet::Cancel { .. } | Packet::Credit { .. } => return None,
        };
        Packet::Response {
            id,
            result: Err(fault),
        }
        .message()
    }

    pub async fn run<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        socket: WebSocketStream<S>,
        peer: &str,
        handler: Arc<dyn Handler>,
    ) {
        let (mut sink, mut source) = socket.split();
        let mut tick = interval(Duration::from_secs(10));
        let mut seen = Instant::now();
        let mut inbound = Inbound::default();
        loop {
            let outgoing = tokio::select! {
                Some(done) = inbound.tasks.join_next_with_id(), if !inbound.tasks.is_empty() => {
                    inbound.reap(done);
                    continue;
                }
                _ = tick.tick() => {
                    if seen.elapsed() > Duration::from_secs(35) { break; }
                    Message::Ping(Vec::new().into())
                }
                Some(packet) = self.rx.recv() => {
                    let Some(message) = self.encode(packet, &mut inbound) else { continue };
                    message
                }
                frame = source.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    self.channel.seen();
                    seen = Instant::now();
                    match frame {
                        Message::Ping(data) => Message::Pong(data),
                        Message::Pong(_) => continue,
                        Message::Binary(data) => {
                            let Ok(packet) = serde_json::from_slice::<Packet>(&data) else { break };
                            let Some(reply) = self.incoming(packet, &mut inbound, peer, &handler) else { continue };
                            let Some(message) = self.encode(reply, &mut inbound) else { continue };
                            message
                        }
                        _ => break,
                    }
                }
            };
            if !matches!(
                timeout(Duration::from_secs(10), sink.send(outgoing)).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        self.rx.close();
        self.channel.disconnect();
        inbound.tasks.abort_all();
    }
}
