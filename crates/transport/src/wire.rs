//! Bounded, bidirectional request channel. Reconnecting creates fresh pending
//! and inbound task maps. The transport never replays a command.
mod channel;
mod delivery;
#[cfg(test)]
mod tests;

use super::{Handler, Request};
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
pub(crate) use channel::{Channel, offline};
use delivery::Ticket;
pub use delivery::{Delivery, Events};
use futures_util::{Sink, SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, future::poll_fn, pin::Pin, sync::Arc, time::Duration};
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
        #[serde(skip)]
        local: Option<Ticket>,
    },
    Event {
        id: Uuid,
        event: Value,
        #[serde(skip)]
        local: Option<Ticket>,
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
    fn failure(id: Uuid, fault: Fault) -> Self {
        Self::Response {
            id,
            result: Err(fault),
            local: None,
        }
    }
}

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
    ticket: Ticket,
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
            stream.ticket.close();
            stream.task.abort();
        }
    }

    fn reject(&mut self, id: Uuid, ticket: &Ticket, error: Fault) -> Option<Message> {
        ticket.close();
        if self
            .streams
            .get(&id)
            .is_some_and(|stream| stream.ticket.same_call(ticket))
        {
            self.cancel(id);
        }
        Packet::failure(id, error).message()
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
            return Some(Packet::failure(id, channel::busy()));
        }
        let channel = channel.clone();
        let tx = channel.queue.clone();
        let handler = handler.clone();
        let peer = peer.to_owned();
        let window = stream.then(|| Arc::new(Semaphore::new(STREAM_WINDOW)));
        let send_window = window.clone();
        let ticket = Ticket::default();
        let mut local = ticket.clone();
        let task = self.tasks.spawn(async move {
            let (events, rx) = mpsc::channel(8);
            let dispatch = handler.handle(&peer, request, events);
            let pump = local.forward(id, rx, send_window.as_deref(), &tx);
            // A queued task may not have polled the handler yet when its
            // channel is revoked. Do not dispatch it under a new pairing.
            let result = tokio::select! {
                biased;
                _ = channel.revoked() => return,
                result = async {
                    if stream {
                        // A delivery failure cancels a stream immediately. A
                        // handler error still follows its permitted events.
                        tokio::try_join!(async { Ok(dispatch.await) }, pump)
                            .and_then(|(result, ())| result)
                    } else {
                        let (result, sent) = tokio::join!(dispatch, pump);
                        sent.and(result)
                    }
                } => result,
            };
            let _ = tx
                .send(Packet::Response {
                    id,
                    result,
                    local: Some(local),
                })
                .await;
        });
        if let Some(window) = window {
            self.streams.insert(
                id,
                Outbound {
                    task,
                    window,
                    ticket,
                },
            );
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
            Packet::Response { id, result, .. } => self.channel.resolve(id, result),
            Packet::Event { id, event, .. } => self.channel.event(id, event),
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
        // Serialization and releasing a large JSON tree can both be slow.
        // Recheck after doing both, when the socket is ready to write.
        let encoded = packet.message();
        let (id, local) = match packet {
            Packet::Request { id, .. } => {
                if encoded.is_none() {
                    self.channel.resolve(id, Err(oversized()));
                }
                return encoded;
            }
            Packet::Cancel { .. } | Packet::Credit { .. } => return encoded,
            Packet::Event { id, event, local } => {
                drop(event);
                (id, local)
            }
            Packet::Response { id, result, local } => {
                drop(result);
                (id, local)
            }
        };
        if !self.channel.is_open() {
            return None;
        }
        if let Some(ticket) = local {
            if ticket.closed() {
                return None;
            }
            if let Err(error) = ticket.check() {
                return inbound.reject(id, &ticket, error);
            }
            if encoded.is_none() {
                return inbound.reject(id, &ticket, oversized());
            }
        }
        encoded.or_else(|| Packet::failure(id, oversized()).message())
    }

    pub async fn run<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        mut socket: WebSocketStream<S>,
        peer: &str,
        handler: Arc<dyn Handler>,
    ) {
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
                    Outgoing::Control(Message::Ping(Vec::new().into()))
                }
                Some(packet) = self.rx.recv() => Outgoing::Data(packet),
                frame = socket.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    self.channel.seen();
                    seen = Instant::now();
                    match frame {
                        Message::Ping(data) => Outgoing::Control(Message::Pong(data)),
                        Message::Pong(_) => continue,
                        Message::Binary(data) => {
                            let Ok(packet) = serde_json::from_slice::<Packet>(&data) else { break };
                            let Some(reply) = self.incoming(packet, &mut inbound, peer, &handler) else { continue };
                            Outgoing::Data(reply)
                        }
                        _ => break,
                    }
                }
            };
            let write = async {
                poll_fn(|cx| Pin::new(&mut socket).poll_ready(cx)).await?;
                let message = match outgoing {
                    Outgoing::Control(message) => message,
                    Outgoing::Data(packet) => {
                        let Some(message) = self.encode(packet, &mut inbound) else {
                            return Ok(());
                        };
                        message
                    }
                };
                // start_send commits the frame. Never retry accepted bytes.
                Pin::new(&mut socket).start_send(message)?;
                socket.flush().await
            };
            if !matches!(timeout(Duration::from_secs(10), write).await, Ok(Ok(()))) {
                break;
            }
        }
        self.rx.close();
        self.channel.disconnect();
        inbound.tasks.abort_all();
    }
}

fn oversized() -> Fault {
    Fault::new("size_limit", "Peer message exceeds the size limit")
}

enum Outgoing {
    Control(Message),
    Data(Packet),
}
